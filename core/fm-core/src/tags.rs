//! 访达标签（Finder tags）的读写。
//!
//! 标签存在文件的扩展属性 `com.apple.metadata:_kMDItemUserTags` 里，
//! 内容是一个二进制 plist 字符串数组，每项形如 `"红色\n6"`：
//! 前半是标签名，`\n` 后面是颜色序号。没设颜色的标签只有名字。
//!
//! 颜色序号与 Finder 的对应关系（0 表示无颜色）：
//! 1 灰、2 绿、3 紫、4 蓝、5 黄、6 红、7 橙。

use std::path::Path;

/// 扩展属性名。
const XATTR_NAME: &str = "com.apple.metadata:_kMDItemUserTags";

/// 一个访达标签。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// 标签名，不含颜色后缀。
    pub name: String,
    /// 颜色序号，0 表示没有颜色。
    pub color: u8,
}

impl Tag {
    pub fn new(name: impl Into<String>, color: u8) -> Self {
        Tag {
            name: name.into(),
            color,
        }
    }

    /// 按标签名推断默认颜色（Finder 内置的七种颜色标签）。
    pub fn with_default_color(name: impl Into<String>) -> Self {
        let name = name.into();
        let color = default_color_for(&name);
        Tag { name, color }
    }

    /// 序列化成 plist 里的字符串形式：`名字\n颜色`。
    fn to_storage(&self) -> String {
        if self.color == 0 {
            self.name.clone()
        } else {
            format!("{}\n{}", self.name, self.color)
        }
    }

    /// 从 plist 里的字符串解析；没有颜色后缀时颜色为 0。
    fn from_storage(raw: &str) -> Self {
        match raw.split_once('\n') {
            Some((name, color)) => Tag {
                name: name.to_string(),
                color: color.trim().parse::<u8>().unwrap_or(0),
            },
            None => Tag {
                name: raw.to_string(),
                color: 0,
            },
        }
    }
}

/// Finder 内置颜色标签的默认颜色序号。
pub fn default_color_for(name: &str) -> u8 {
    match name {
        "灰色" | "Gray" | "Grey" => 1,
        "绿色" | "Green" => 2,
        "紫色" | "Purple" => 3,
        "蓝色" | "Blue" => 4,
        "黄色" | "Yellow" => 5,
        "红色" | "Red" => 6,
        "橙色" | "Orange" => 7,
        _ => 0,
    }
}

/// 读一个路径的标签；没有标签或读不到时返回空数组（不报错）。
pub fn read_tags(path: &Path) -> Vec<Tag> {
    let Some(data) = read_xattr(path) else {
        return Vec::new();
    };
    parse_tags(&data)
}

/// 批量读标签，顺序与入参一致。
pub fn read_tags_many(paths: &[std::path::PathBuf]) -> Vec<Vec<Tag>> {
    paths.iter().map(|p| read_tags(p)).collect()
}

/// 写入标签。传空数组等于清除标签。返回是否成功。
pub fn write_tags(path: &Path, tags: &[Tag]) -> bool {
    if tags.is_empty() {
        return remove_xattr(path);
    }
    let Some(data) = encode_tags(tags) else {
        return false;
    };
    write_xattr(path, &data)
}

/// 解析 plist 数据里的标签数组。数据坏掉时返回空数组。
fn parse_tags(data: &[u8]) -> Vec<Tag> {
    let Ok(value) = plist::Value::from_reader(std::io::Cursor::new(data)) else {
        return Vec::new();
    };
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| item.as_string())
        .map(Tag::from_storage)
        .collect()
}

/// 把标签编码成 plist 二进制，供测试与外部复用。
pub fn encode_tags(tags: &[Tag]) -> Option<Vec<u8>> {
    let raw: Vec<String> = tags.iter().map(Tag::to_storage).collect();
    let mut buffer: Vec<u8> = Vec::new();
    plist::to_writer_binary(&mut buffer, &raw).ok()?;
    Some(buffer)
}

// MARK: - 扩展属性

#[cfg(target_os = "macos")]
fn read_xattr(path: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;

    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let c_name = std::ffi::CString::new(XATTR_NAME).ok()?;

    // 先问长度，再按长度分配读一次。文件没有该属性时 getxattr 返回 -1。
    let size = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            0,
        )
    };
    if size <= 0 {
        return None;
    }
    let mut buffer = vec![0u8; size as usize];
    let read = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            buffer.as_mut_ptr() as *mut libc::c_void,
            buffer.len(),
            0,
            0,
        )
    };
    if read < 0 {
        return None;
    }
    buffer.truncate(read as usize);
    Some(buffer)
}

#[cfg(target_os = "macos")]
fn write_xattr(path: &Path, data: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let Ok(c_name) = std::ffi::CString::new(XATTR_NAME) else {
        return false;
    };
    let result = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            data.as_ptr() as *const libc::c_void,
            data.len(),
            0,
            0,
        )
    };
    result == 0
}

#[cfg(target_os = "macos")]
fn remove_xattr(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let Ok(c_name) = std::ffi::CString::new(XATTR_NAME) else {
        return false;
    };
    let result = unsafe { libc::removexattr(c_path.as_ptr(), c_name.as_ptr(), 0) };
    // 本来就没有这个属性也算成功。
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOATTR)
}

#[cfg(not(target_os = "macos"))]
fn read_xattr(_path: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(not(target_os = "macos"))]
fn write_xattr(_path: &Path, _data: &[u8]) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
fn remove_xattr(_path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("创建临时目录")
    }

    #[test]
    fn tag_storage_roundtrip() {
        let tag = Tag::new("红色", 6);
        assert_eq!(tag.to_storage(), "红色\n6");
        assert_eq!(Tag::from_storage("红色\n6"), tag);
    }

    #[test]
    fn tag_without_color_has_no_suffix() {
        let tag = Tag::new("待办", 0);
        assert_eq!(tag.to_storage(), "待办");
        assert_eq!(Tag::from_storage("待办"), tag);
    }

    #[test]
    fn builtin_names_get_default_colors() {
        assert_eq!(default_color_for("红色"), 6);
        assert_eq!(default_color_for("Red"), 6);
        assert_eq!(default_color_for("绿色"), 2);
        assert_eq!(default_color_for("随便写"), 0);
    }

    #[test]
    fn missing_tags_return_empty() {
        let dir = temp_dir();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        assert!(read_tags(&file).is_empty());
    }

    #[test]
    fn missing_file_returns_empty() {
        let dir = temp_dir();
        assert!(read_tags(&dir.path().join("nope.txt")).is_empty());
    }

    #[test]
    fn write_then_read_roundtrip() {
        let dir = temp_dir();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();

        let tags = vec![Tag::new("红色", 6), Tag::new("工作", 0)];
        assert!(write_tags(&file, &tags), "写入标签应成功");
        assert_eq!(read_tags(&file), tags);
    }

    #[test]
    fn clearing_tags_removes_attribute() {
        let dir = temp_dir();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();

        assert!(write_tags(&file, &[Tag::new("红色", 6)]));
        assert!(!read_tags(&file).is_empty());

        assert!(write_tags(&file, &[]), "清除标签应成功");
        assert!(read_tags(&file).is_empty());
    }

    #[test]
    fn write_tags_on_directory_works() {
        let dir = temp_dir();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();

        let tags = vec![Tag::with_default_color("蓝色")];
        assert!(write_tags(&folder, &tags));
        assert_eq!(read_tags(&folder), tags);
    }

    #[test]
    fn read_tags_many_keeps_order() {
        let dir = temp_dir();
        let first = dir.path().join("a.txt");
        let second = dir.path().join("b.txt");
        fs::write(&first, b"x").unwrap();
        fs::write(&second, b"y").unwrap();
        write_tags(&second, &[Tag::new("绿色", 2)]);

        let result = read_tags_many(&[first, second]);
        assert_eq!(result.len(), 2);
        assert!(result[0].is_empty());
        assert_eq!(result[1], vec![Tag::new("绿色", 2)]);
    }

    #[test]
    fn corrupt_data_is_ignored() {
        assert!(parse_tags(b"not a plist").is_empty());
        assert!(parse_tags(b"").is_empty());
    }
}
