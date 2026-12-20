//! DirectoryModel 的行为测试：自然排序、过滤、分页、大目录排序正确性。

use std::path::PathBuf;

use fm_core::{list_dir_all_fallback, DirectoryModel, EntryKind, FileEntry, SortColumn};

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
fn natural_order_like_finder() {
    let m = DirectoryModel::new(vec![
        entry("文件10", EntryKind::File, Some(1), 0),
        entry("文件2", EntryKind::File, Some(1), 0),
        entry("文件1", EntryKind::File, Some(1), 0),
        entry("file20.txt", EntryKind::File, Some(1), 0),
        entry("file3.txt", EntryKind::File, Some(1), 0),
    ]);
    assert_eq!(
        names(&m),
        vec!["file3.txt", "file20.txt", "文件1", "文件2", "文件10"]
    );
}

#[test]
fn folders_first_then_files() {
    let m = DirectoryModel::new(vec![
        entry("zzz.txt", EntryKind::File, Some(1), 0),
        entry("aaa", EntryKind::Dir, None, 0),
        entry("mmm.txt", EntryKind::File, Some(1), 0),
        entry("bbb", EntryKind::Dir, None, 0),
    ]);
    assert_eq!(names(&m), vec!["aaa", "bbb", "mmm.txt", "zzz.txt"]);
}

#[test]
fn filter_keeps_sort_order() {
    let mut m = DirectoryModel::new(vec![
        entry("report10.pdf", EntryKind::File, Some(1), 0),
        entry("report2.pdf", EntryKind::File, Some(1), 0),
        entry("photo.png", EntryKind::File, Some(1), 0),
    ]);
    m.set_filter("REPORT");
    assert_eq!(names(&m), vec!["report2.pdf", "report10.pdf"]);
}

#[test]
fn filter_then_sort() {
    let mut m = DirectoryModel::new(vec![
        entry("a1", EntryKind::File, Some(1), 10),
        entry("a2", EntryKind::File, Some(1), 20),
        entry("b1", EntryKind::File, Some(1), 30),
    ]);
    m.set_filter("a");
    m.sort(SortColumn::Modified, false);
    assert_eq!(names(&m), vec!["a2", "a1"]);
}

#[test]
fn paging_returns_stable_slices() {
    let m = DirectoryModel::new(
        (0..1000)
            .map(|i| entry(&format!("f{i:04}"), EntryKind::File, Some(1), 0))
            .collect(),
    );
    let first = m.rows(0, 256);
    assert_eq!(first.len(), 256);
    assert_eq!(first[0].name, "f0000");
    assert_eq!(first[255].name, "f0255");

    let second = m.rows(256, 256);
    assert_eq!(second[0].name, "f0256");
}

#[test]
fn hundred_thousand_entries_sort_correctly_and_quickly() {
    // 故意打乱顺序，名字带数字，验证自然排序。
    let mut entries: Vec<FileEntry> = (0..100_000)
        .map(|i| {
            entry(
                &format!("file{}.txt", (i * 7919) % 100_000),
                EntryKind::File,
                Some(1),
                0,
            )
        })
        .collect();
    entries.push(entry("目录", EntryKind::Dir, None, 0));

    let start = std::time::Instant::now();
    let mut m = DirectoryModel::new(entries);
    m.sort(SortColumn::Size, true);
    let sort_size = start.elapsed();

    let start = std::time::Instant::now();
    m.sort(SortColumn::Name, true);
    let sort_name = start.elapsed();

    assert_eq!(m.len(), 100_001);
    // 第一个是文件夹
    assert_eq!(m.row(0).unwrap().name, "目录");
    // 第二个应该是 file0.txt
    assert_eq!(m.row(1).unwrap().name, "file0.txt");

    // 目标：10 万条重排序 < 100 ms。留出宽裕的 CI 余量。
    // CI 的共享机器比本机慢数倍，阈值按最慢的 runner 留余量。
    assert!(
        sort_name.as_millis() < 1500,
        "按名称排序耗时 {sort_name:?}，超过 1500 ms"
    );
    assert!(
        sort_size.as_millis() < 1500,
        "按大小排序耗时 {sort_size:?}，超过 1500 ms"
    );
}

#[test]
fn view_index_lookup() {
    let m = DirectoryModel::new(vec![
        entry("b", EntryKind::File, Some(1), 0),
        entry("a", EntryKind::File, Some(1), 0),
    ]);
    // entries 里 b 在下标 0，a 在下标 1；视图中 a 在前。
    assert_eq!(m.source_index(0), Some(1));
    assert_eq!(m.source_index(1), Some(0));
    assert_eq!(m.view_index_of(1), Some(0));
}

#[test]
fn apply_path_changes_reports_insert_remove_update() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("a.txt"), b"1").unwrap();
    std::fs::write(root.join("b.txt"), b"22").unwrap();

    let mut model = DirectoryModel::new(list_dir_all_fallback(root).unwrap());
    assert_eq!(model.len(), 2);

    // 新增一个文件
    std::fs::write(root.join("c.txt"), b"333").unwrap();
    let changes = model.apply_path_changes(&[root.join("c.txt")]);
    assert_eq!(model.len(), 3);
    assert_eq!(changes.inserted.len(), 1, "{changes:?}");
    assert!(changes.removed.is_empty());
    let row = model.row(changes.inserted[0] as usize).unwrap();
    assert_eq!(row.name, "c.txt");

    // 删除一个文件
    std::fs::remove_file(root.join("b.txt")).unwrap();
    let changes = model.apply_path_changes(&[root.join("b.txt")]);
    assert_eq!(model.len(), 2);
    assert_eq!(changes.removed.len(), 1, "{changes:?}");
    assert!(changes.inserted.is_empty());

    // 修改大小
    std::fs::write(root.join("a.txt"), b"123456").unwrap();
    let changes = model.apply_path_changes(&[root.join("a.txt")]);
    assert_eq!(model.len(), 2);
    assert_eq!(changes.updated.len(), 1, "{changes:?}");
    let row = model.row(changes.updated[0] as usize).unwrap();
    assert_eq!(row.size, Some(6));
}

#[test]
fn apply_path_changes_keeps_sort_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["file1.txt", "file3.txt"] {
        std::fs::write(root.join(name), b"x").unwrap();
    }
    let mut model = DirectoryModel::new(list_dir_all_fallback(root).unwrap());
    std::fs::write(root.join("file2.txt"), b"x").unwrap();
    model.apply_path_changes(&[root.join("file2.txt")]);

    let names: Vec<String> = model.rows(0, 10).iter().map(|e| e.name.clone()).collect();
    assert_eq!(names, vec!["file1.txt", "file2.txt", "file3.txt"]);
}

#[test]
fn hidden_files_are_filtered_by_default() {
    let m = DirectoryModel::new(vec![
        entry("visible.txt", EntryKind::File, Some(1), 0),
        entry(".hidden", EntryKind::File, Some(1), 0),
    ]);
    assert_eq!(names(&m), vec!["visible.txt"]);
    assert_eq!(m.total_len(), 2, "隐藏项仍在 entries 里，只是不进视图");
    assert!(!m.show_hidden());
}

#[test]
fn set_show_hidden_toggles_view() {
    let mut m = DirectoryModel::new(vec![
        entry("visible.txt", EntryKind::File, Some(1), 0),
        entry(".hidden", EntryKind::File, Some(1), 0),
    ]);
    m.set_show_hidden(true);
    assert_eq!(names(&m), vec![".hidden", "visible.txt"]);
    assert!(m.show_hidden());

    m.set_show_hidden(false);
    assert_eq!(names(&m), vec!["visible.txt"]);
}

#[test]
fn show_hidden_combines_with_filter() {
    let mut m = DirectoryModel::new(vec![
        entry("alpha.txt", EntryKind::File, Some(1), 0),
        entry(".alpha-hidden", EntryKind::File, Some(1), 0),
        entry("beta.txt", EntryKind::File, Some(1), 0),
    ]);
    m.set_filter("alpha");
    assert_eq!(names(&m), vec!["alpha.txt"]);

    m.set_show_hidden(true);
    assert_eq!(names(&m), vec![".alpha-hidden", "alpha.txt"]);
}

#[test]
fn indices_of_paths_returns_view_positions() {
    let m = DirectoryModel::new(vec![
        entry("b.txt", EntryKind::File, Some(1), 0),
        entry("a.txt", EntryKind::File, Some(2), 0),
        entry("c.txt", EntryKind::File, Some(3), 0),
    ]);
    // 按名称排序后是 a.txt(0) b.txt(1) c.txt(2)。
    let paths: Vec<PathBuf> = ["c.txt", "a.txt", "nope.txt"]
        .iter()
        .map(|n| PathBuf::from("/tmp").join(n))
        .collect();
    let result = m.indices_of_paths(&paths);
    assert_eq!(result, vec![Some(2), Some(0), None]);
}

#[test]
fn indices_of_paths_skips_hidden_and_filtered() {
    let mut m = DirectoryModel::new(vec![
        entry("keep.txt", EntryKind::File, Some(1), 0),
        entry(".hidden.txt", EntryKind::File, Some(2), 0),
        entry("other.log", EntryKind::File, Some(3), 0),
    ]);
    m.set_filter("keep");
    let paths: Vec<PathBuf> = [".hidden.txt", "keep.txt", "other.log"]
        .iter()
        .map(|n| PathBuf::from("/tmp").join(n))
        .collect();
    // 过滤后只有 keep.txt 在视图里。
    assert_eq!(m.indices_of_paths(&paths), vec![None, Some(0), None]);
}

#[test]
fn view_paths_matches_view_order() {
    let m = DirectoryModel::new(vec![
        entry("z.txt", EntryKind::File, Some(1), 0),
        entry("a.txt", EntryKind::File, Some(2), 0),
    ]);
    let names: Vec<String> = m
        .view_paths()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.txt", "z.txt"]);
}

/// 第二批：后台排序算 view 的期间，实时更新删掉了条目 →
/// 旧 view 的下标可能越界，install_view 必须发现并重算，不能 panic。
#[test]
fn installing_stale_view_after_deletions_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for i in 0..10 {
        std::fs::write(root.join(format!("f{i:02}.txt")), b"x").unwrap();
    }
    let mut model = DirectoryModel::new(list_dir_all_fallback(root).unwrap());
    let (stale_view, stale_generation) = model.compute_view(SortColumn::Name, true, "");

    // 排序还算完，实时更新删了 5 个文件
    let removed: Vec<PathBuf> = (0..5).map(|i| root.join(format!("f{i:02}.txt"))).collect();
    for p in &removed {
        std::fs::remove_file(p).unwrap();
    }
    model.apply_path_changes(&removed);
    assert_eq!(model.len(), 5);

    // 拿旧视图去安装：条目已删，旧下标越界 → 必须发现并重算，不能 panic
    model.install_view(stale_view, SortColumn::Size, false, stale_generation);
    let rows = model.rows(0, 100);
    assert_eq!(rows.len(), 5);
    // 重算后仍按新排序（Size 降序；等大按名称降序）
    assert_eq!(rows[0].name, "f09.txt");
}

#[test]
fn folder_priority_survives_direction_and_all_columns() {
    let mut model = DirectoryModel::new(vec![
        entry("z", EntryKind::Dir, None, 5),
        entry("a", EntryKind::File, Some(0), 1),
        entry("b", EntryKind::File, Some(8), 8),
    ]);
    for column in [SortColumn::Name, SortColumn::Size, SortColumn::Modified, SortColumn::Kind] {
        for ascending in [true, false] {
            model.sort(column, ascending);
            assert_eq!(model.row(0).unwrap().name, "z");
        }
    }
}

#[test]
fn mixed_folders_use_normal_name_and_size_order() {
    let mut model = DirectoryModel::new(vec![
        entry("b", EntryKind::Dir, None, 0),
        entry("a", EntryKind::File, Some(0), 1),
        entry("c", EntryKind::File, Some(8), 2),
    ]);
    let (stale, generation) = model.compute_view(SortColumn::Name, true, "");
    model.set_folders_first(false);
    model.install_view(stale, SortColumn::Name, true, generation);
    assert_eq!(names(&model), ["a", "b", "c"]);
    model.sort(SortColumn::Size, false);
    assert_eq!(names(&model), ["c", "b", "a"]);
    model.set_folders_first(true);
    assert_eq!(names(&model), ["b", "c", "a"]);
}
