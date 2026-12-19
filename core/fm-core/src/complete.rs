//! 路径补全：地址栏输入时的 Tab 补全候选。
//!
//! 输入可以是绝对路径、`~` 开头的路径，或相对路径（相对 `cwd`）。
//! 只读目录名，不碰文件内容。

use std::path::{Path, PathBuf};

use crate::entry::ListError;
use crate::listing::list_dir_fallback_streaming;

/// 默认最多返回多少条候选。
pub const DEFAULT_COMPLETION_LIMIT: usize = 50;

/// 把 `~` 展开成当前用户的主目录。
pub fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        return home_dir();
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(input)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// 把输入拆成「要读的目录」和「名字前缀」。
///
/// - `/Users/alice/Doc` → (`/Users/alice`, `Doc`)
/// - `/Users/alice/`    → (`/Users/alice`, ``)
/// - `~/Dow`         → (`$HOME`, `Dow`)
/// - `Dow`           → (`cwd`, `Dow`)
fn split_input(input: &str, cwd: &Path) -> (PathBuf, String) {
    let expanded = expand_tilde(input);
    let (dir, prefix) = match input.rfind('/') {
        Some(index) => {
            let dir_part = &input[..=index];
            let prefix = &input[index + 1..];
            (expand_tilde(dir_part), prefix.to_string())
        }
        None => (cwd.to_path_buf(), input.to_string()),
    };
    let _ = expanded; // 只用于确认 `~` 能被识别
    (dir, prefix)
}

/// 路径补全候选。
///
/// 返回的每一项都是可以直接拿去跳转的完整路径；目录以 `/` 结尾。
/// 前缀匹配忽略大小写，按自然顺序排序。
pub fn complete_path(
    input: &str,
    cwd: &Path,
    limit: usize,
) -> Result<Vec<String>, ListError> {
    let limit = limit.max(1);
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let (dir, prefix) = split_input(input, cwd);
    let prefix_lower = prefix.to_lowercase();

    let mut matches: Vec<(String, bool)> = Vec::new(); // (完整路径, 是否目录)
    list_dir_fallback_streaming(&dir, 2000, 2000, |batch| {
        for entry in batch {
            if matches.len() >= limit * 4 {
                return;
            }
            if entry.is_hidden && !prefix.starts_with('.') {
                continue;
            }
            if !entry.name.to_lowercase().starts_with(&prefix_lower) {
                continue;
            }
            let is_dir = entry.kind.is_dir_like();
            let mut full = entry.path.to_string_lossy().into_owned();
            if is_dir && !full.ends_with('/') {
                full.push('/');
            }
            matches.push((full, is_dir));
        }
    })?;

    // 目录在前，再按自然顺序。
    matches.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| crate::model::natural_cmp(&a.0, &b.0))
    });
    matches.truncate(limit);
    Ok(matches.into_iter().map(|(path, _)| path).collect())
}

/// 只列子文件夹，供左侧文件夹树懒加载。
pub fn list_subdirectories(path: &Path, limit: usize) -> Result<Vec<String>, ListError> {
    let limit = limit.max(1);
    let mut dirs: Vec<String> = Vec::new();
    list_dir_fallback_streaming(path, 2000, 2000, |batch| {
        for entry in batch {
            if dirs.len() >= limit {
                return;
            }
            if entry.is_hidden {
                continue;
            }
            if entry.kind.is_dir_like() {
                dirs.push(entry.path.to_string_lossy().into_owned());
            }
        }
    })?;
    dirs.sort_by(|a, b| crate::model::natural_cmp(a, b));
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tilde_expands_to_home() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand_tilde("~"), PathBuf::from(&home));
        assert_eq!(
            expand_tilde("~/Documents"),
            PathBuf::from(&home).join("Documents")
        );
        assert_eq!(expand_tilde("/tmp"), PathBuf::from("/tmp"));
    }

    #[test]
    fn split_keeps_directory_part() {
        let cwd = Path::new("/tmp");
        let (dir, prefix) = split_input("/usr/lo", cwd);
        assert_eq!(dir, PathBuf::from("/usr/"));
        assert_eq!(prefix, "lo");

        let (dir2, prefix2) = split_input("/usr/", cwd);
        assert_eq!(dir2, PathBuf::from("/usr/"));
        assert_eq!(prefix2, "");

        let (dir3, prefix3) = split_input("abc", cwd);
        assert_eq!(dir3, PathBuf::from("/tmp"));
        assert_eq!(prefix3, "abc");
    }

    #[test]
    fn completes_matching_names() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("alpha.txt"), b"x").unwrap();
        fs::write(dir.path().join("beta.txt"), b"x").unwrap();
        fs::create_dir(dir.path().join("alpine")).unwrap();

        let input = format!("{}/al", dir.path().display());
        let got = complete_path(&input, dir.path(), 10).unwrap();
        assert_eq!(got.len(), 2);
        // 目录排在前面，且以 / 结尾
        assert!(got[0].ends_with("alpine/"), "实际：{got:?}");
        assert!(got[1].ends_with("alpha.txt"));
    }

    #[test]
    fn completion_is_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Report.PDF"), b"x").unwrap();
        let input = format!("{}/rep", dir.path().display());
        let got = complete_path(&input, dir.path(), 10).unwrap();
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn empty_input_returns_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(complete_path("", dir.path(), 10).unwrap().is_empty());
    }

    #[test]
    fn no_match_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let input = format!("{}/zzz", dir.path().display());
        assert!(complete_path(&input, dir.path(), 10).unwrap().is_empty());
    }

    #[test]
    fn limit_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..30 {
            fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").unwrap();
        }
        let input = format!("{}/f", dir.path().display());
        assert_eq!(complete_path(&input, dir.path(), 5).unwrap().len(), 5);
    }

    #[test]
    fn missing_directory_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let input = format!("{}/nope/x", dir.path().display());
        assert_eq!(
            complete_path(&input, dir.path(), 10).unwrap_err(),
            ListError::NotFound
        );
    }

    #[test]
    fn hidden_names_only_complete_when_prefix_has_dot() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), b"x").unwrap();
        fs::write(dir.path().join("env.txt"), b"x").unwrap();

        let plain = format!("{}/env", dir.path().display());
        assert_eq!(complete_path(&plain, dir.path(), 10).unwrap().len(), 1);

        let dotted = format!("{}/.env", dir.path().display());
        let got = complete_path(&dotted, dir.path(), 10).unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].ends_with(".env"));
    }

    #[test]
    fn subdirectories_exclude_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("b_dir")).unwrap();
        fs::create_dir(dir.path().join("a_dir")).unwrap();
        fs::write(dir.path().join("file.txt"), b"x").unwrap();
        fs::create_dir(dir.path().join(".hidden_dir")).unwrap();

        let got = list_subdirectories(dir.path(), 10).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got[0].ends_with("a_dir"));
        assert!(got[1].ends_with("b_dir"));
    }

    #[test]
    fn subdirectories_on_missing_path_errors() {
        assert!(list_subdirectories(Path::new("/tmp/ferry-nope-123"), 10).is_err());
    }
}
