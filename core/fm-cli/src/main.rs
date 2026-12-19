//! Ferry 核心的命令行测试与基准工具。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use fm_core::{list_dir, list_dir_fallback, DirectoryModel, EntryKind, FileEntry, SortColumn};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("version") | Some("--version") => {
            println!("{}", fm_core::core_version());
            ExitCode::SUCCESS
        }
        Some("ls") => match args.get(1) {
            Some(path) => run_ls(Path::new(path)),
            None => usage_error("ls 需要路径：fm-cli ls <path>"),
        },
        Some("gen") => match (args.get(1), args.get(2)) {
            (Some(dir), Some(n)) => match n.parse::<usize>() {
                Ok(n) => run_gen(Path::new(dir), n),
                Err(_) => usage_error("gen 的第二个参数必须是数字：fm-cli gen <dir> <n>"),
            },
            _ => usage_error("gen 需要两个参数：fm-cli gen <dir> <n>"),
        },
        Some("bench-list") => match args.get(1) {
            Some(path) => run_bench(Path::new(path)),
            None => usage_error("bench-list 需要路径：fm-cli bench-list <path>"),
        },
        Some(other) => usage_error(&format!("未知子命令: {other}")),
    }
}

fn usage_error(msg: &str) -> ExitCode {
    eprintln!("{msg}");
    eprintln!("用法:");
    eprintln!("  fm-cli version");
    eprintln!("  fm-cli ls <path>");
    eprintln!("  fm-cli gen <dir> <n>");
    eprintln!("  fm-cli bench-list <path>");
    ExitCode::from(2)
}

/// 打印前 50 行。
fn run_ls(path: &Path) -> ExitCode {
    let mut entries: Vec<FileEntry> = Vec::new();
    match list_dir(path, |batch| entries.extend(batch)) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    }

    let total = entries.len();
    let mut model = DirectoryModel::new(entries);
    model.sort(SortColumn::Name, true);

    println!("{:<40} {:<8} {:>12}  修改时间", "名称", "类型", "大小");
    for entry in model.rows(0, 50) {
        println!(
            "{:<40} {:<8} {:>12}  {}",
            entry.name,
            entry.kind.display_label(),
            match entry.size {
                Some(n) => n.to_string(),
                None => "-".to_string(),
            },
            entry.modified_ms
        );
    }
    if total > 50 {
        println!("…… 共 {total} 项，只显示前 50 项");
    } else {
        println!("共 {total} 项");
    }
    ExitCode::SUCCESS
}

/// 生成 n 个测试文件，名字带数字以便验证自然排序。
fn run_gen(dir: &Path, n: usize) -> ExitCode {
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("创建目录失败：{e}");
        return ExitCode::from(1);
    }
    let start = Instant::now();
    let mut written = 0usize;
    for i in 0..n {
        let name = format!("file{}.txt", i);
        let path: PathBuf = dir.join(name);
        match std::fs::write(&path, b"") {
            Ok(()) => written += 1,
            Err(e) => {
                eprintln!("写文件失败 {}：{e}", path.display());
                return ExitCode::from(1);
            }
        }
    }
    // 顺带造几个文件夹，便于验证「文件夹在前」。
    for name in ["folderA", "folderB"] {
        let _ = std::fs::create_dir_all(dir.join(name));
    }
    println!(
        "已生成 {written} 个文件到 {}，耗时 {:.2?}",
        dir.display(),
        start.elapsed()
    );
    ExitCode::SUCCESS
}

/// 打印第一批耗时与总耗时。
fn run_bench(path: &Path) -> ExitCode {
    // 1. getattrlistbulk
    let start = Instant::now();
    let mut first_batch_at: Option<f64> = None;
    let mut count = 0usize;
    let mut batch_sizes: Vec<usize> = Vec::new();

    let result = list_dir(path, |batch| {
        if first_batch_at.is_none() {
            first_batch_at = Some(start.elapsed().as_secs_f64() * 1000.0);
        }
        count += batch.len();
        batch_sizes.push(batch.len());
    });
    let bulk_total = start.elapsed();

    if let Err(e) = result {
        eprintln!("{e}");
        return ExitCode::from(1);
    }

    // 2. read_dir 兜底（作为对比）
    let start = Instant::now();
    let mut fb_first: Option<f64> = None;
    let mut fb_count = 0usize;
    let fb_result = list_dir_fallback(path, |batch| {
        if fb_first.is_none() {
            fb_first = Some(start.elapsed().as_secs_f64() * 1000.0);
        }
        fb_count += batch.len();
    });
    let fb_total = start.elapsed();

    // 3. 排序耗时
    let mut entries: Vec<FileEntry> = Vec::with_capacity(count);
    list_dir(path, |batch| entries.extend(batch)).ok();
    let start = Instant::now();
    let mut model = DirectoryModel::new(entries);
    let build = start.elapsed();
    let start = Instant::now();
    model.sort(SortColumn::Name, true);
    let sort_name = start.elapsed();
    let start = Instant::now();
    model.sort(SortColumn::Size, false);
    let sort_size = start.elapsed();

    println!("目录：{}", path.display());
    println!("条目数：{count}");
    println!();
    println!("getattrlistbulk：");
    println!(
        "  第一批：{:.1} ms（{} 批）",
        first_batch_at.unwrap_or(0.0),
        batch_sizes.len()
    );
    println!("  总计：  {:.1} ms", bulk_total.as_secs_f64() * 1000.0);
    println!();
    match fb_result {
        Ok(()) => {
            println!("read_dir 兜底：");
            println!("  第一批：{:.1} ms", fb_first.unwrap_or(0.0));
            println!(
                "  总计：  {:.1} ms（{fb_count} 条）",
                fb_total.as_secs_f64() * 1000.0
            );
        }
        Err(e) => println!("read_dir 兜底失败：{e}"),
    }
    println!();
    println!("排序（{} 条）：", model.len());
    println!("  构建模型：{:.1} ms", build.as_secs_f64() * 1000.0);
    println!("  按名称：  {:.1} ms", sort_name.as_secs_f64() * 1000.0);
    println!("  按大小：  {:.1} ms", sort_size.as_secs_f64() * 1000.0);

    // 验收标准检查
    let first_ok = first_batch_at.unwrap_or(f64::MAX) < 100.0;
    let total_ok = bulk_total.as_secs_f64() < 1.0;
    println!();
    println!(
        "验收：第一批 < 100 ms {} ；总计 < 1 s {}",
        if first_ok { "✅" } else { "❌" },
        if total_ok { "✅" } else { "❌" }
    );

    // 让 stdout 立刻刷出，便于管道读取
    let _ = std::io::stdout().flush();

    if first_ok && total_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    }
}

/// 便于在测试里构造条目。
#[allow(dead_code)]
fn sample_entry(name: &str) -> FileEntry {
    FileEntry {
        name_lower: name.to_lowercase(),
        name: name.to_string(),
        path: PathBuf::from(name),
        kind: EntryKind::File,
        size: Some(0),
        modified_ms: 0,
        created_ms: 0,
        is_hidden: false,
        is_dataless: false,
    }
}
