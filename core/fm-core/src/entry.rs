//! 条目数据模型：`FileEntry` 与 `EntryKind`。

use std::fmt;
use std::path::PathBuf;

/// 条目的类型。
///
/// `Package` 是 macOS 的「软件包」（.app、.bundle 等），底层是文件夹，
/// 但界面上按文件对待。阶段 1 用后缀判断，真正的 UTType 判断留给界面层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Package,
    Other,
}

impl EntryKind {
    /// 界面上是否应当成文件夹进入。
    pub fn is_dir_like(self) -> bool {
        matches!(self, EntryKind::Dir)
    }

    /// 是否算「目录类」，用于「文件夹排在文件前面」的排序规则。
    /// 软件包按文件处理，与 Finder 一致。
    pub fn is_folder_for_sort(self) -> bool {
        matches!(self, EntryKind::Dir)
    }

    /// 用于「种类」列的中文描述。
    pub fn display_label(self) -> &'static str {
        match self {
            EntryKind::File => "文件",
            EntryKind::Dir => "文件夹",
            EntryKind::Symlink => "符号链接",
            EntryKind::Package => "软件包",
            EntryKind::Other => "其他",
        }
    }
}

/// 一个目录条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    /// 文件为字节数；文件夹为 `None`（大小要后台递归算）。
    pub size: Option<u64>,
    /// 修改时间，Unix 毫秒。取不到时为 0。
    pub modified_ms: i64,
    /// 创建时间，Unix 毫秒。取不到时为 0。
    pub created_ms: i64,
    pub is_hidden: bool,
    /// iCloud 占位文件（内容在云端）。
    pub is_dataless: bool,
    /// 名字的小写形式，过滤与搜索时直接用，避免每行重复 `to_lowercase`。
    pub name_lower: String,
}

impl FileEntry {
    /// 用于日志与命令行输出的简短描述。
    pub fn summary(&self) -> String {
        format!(
            "{:<40} {:<8} {:>12} {}",
            self.name,
            self.kind.display_label(),
            match self.size {
                Some(n) => n.to_string(),
                None => "-".to_string(),
            },
            self.modified_ms
        )
    }
}

/// 枚举目录时可能出现的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    NotFound,
    NotADirectory,
    PermissionDenied,
    Io(String),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListError::NotFound => write!(f, "路径不存在"),
            ListError::NotADirectory => write!(f, "不是文件夹"),
            ListError::PermissionDenied => write!(f, "无权访问此文件夹"),
            ListError::Io(msg) => write!(f, "读取失败：{msg}"),
        }
    }
}

impl std::error::Error for ListError {}

impl From<std::io::Error> for ListError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => ListError::NotFound,
            std::io::ErrorKind::PermissionDenied => ListError::PermissionDenied,
            std::io::ErrorKind::NotADirectory => ListError::NotADirectory,
            _ => ListError::Io(e.to_string()),
        }
    }
}

/// 按后缀判断是否是软件包。阶段 1 的近似做法。
pub fn is_package_name(name: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        ".app",
        ".appex",
        ".bundle",
        ".framework",
        ".plugin",
        ".kext",
        ".xcodeproj",
        ".xcworkspace",
        ".photoslibrary",
        ".rtfd",
        ".playground",
        ".document",
        ".scptd",
        ".mdimporter",
        ".prefpane",
        ".qlgenerator",
        ".saver",
        ".spotlight",
        ".workflow",
        ".logicx",
        ".band",
        ".fcpbundle",
        ".imovielibrary",
        ".tvlibrary",
    ];
    let lower = name.to_lowercase();
    SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// 名字是否应算隐藏：以 `.` 开头，或带 UF_HIDDEN 标志。
pub fn is_hidden_name(name: &str, flags: u32) -> bool {
    const UF_HIDDEN: u32 = 0x0000_8000;
    name.starts_with('.') || (flags & UF_HIDDEN) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_suffix_matches_case_insensitively() {
        assert!(is_package_name("Safari.app"));
        assert!(is_package_name("Foo.APP"));
        assert!(is_package_name("Photo Library.photoslibrary"));
        assert!(!is_package_name("readme.md"));
        assert!(!is_package_name("app"));
    }

    #[test]
    fn hidden_by_dot_or_flag() {
        assert!(is_hidden_name(".DS_Store", 0));
        assert!(is_hidden_name("normal.txt", 0x8000));
        assert!(!is_hidden_name("normal.txt", 0));
    }

    #[test]
    fn folder_like_only_for_dir() {
        assert!(EntryKind::Dir.is_dir_like());
        assert!(!EntryKind::Package.is_dir_like());
        assert!(!EntryKind::File.is_dir_like());
    }
}
