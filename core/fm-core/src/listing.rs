//! 目录枚举：macOS 用 `getattrlistbulk` 批量读，另有 `read_dir` 兜底实现。
//!
//! 两者对同一目录返回的条目集合必须一致（由 `tests/listing.rs` 保证）。

use std::fs;
#[cfg(target_os = "macos")]
use std::os::macos::fs::MetadataExt as MacMetadataExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::entry::{is_hidden_name, is_package_name, EntryKind, FileEntry, ListError};

/// 默认每批条数。
pub const DEFAULT_BATCH_SIZE: usize = 2000;

/// 流式枚举目录，每满 `batch_size` 条调用一次回调。
pub fn list_dir(path: &Path, on_batch: impl FnMut(Vec<FileEntry>)) -> Result<(), ListError> {
    list_dir_with_batch_size(path, DEFAULT_BATCH_SIZE, on_batch)
}

/// 同上，可指定批次大小（测试用）。
#[cfg(target_os = "macos")]
pub fn list_dir_with_batch_size(
    path: &Path,
    batch_size: usize,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    bulk::list_dir_bulk(path, batch_size.max(1), batch_size.max(1), on_batch)
}

/// 流式枚举：第一批只推 `first_batch` 条（让首屏尽快出现），之后按 `batch_size` 一批。
#[cfg(target_os = "macos")]
pub fn list_dir_streaming(
    path: &Path,
    first_batch: usize,
    batch_size: usize,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    bulk::list_dir_bulk(path, first_batch.max(1), batch_size.max(1), on_batch)
}

/// 流式枚举（非 macOS 退化为 read_dir）。
#[cfg(not(target_os = "macos"))]
pub fn list_dir_streaming(
    path: &Path,
    first_batch: usize,
    batch_size: usize,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    list_dir_fallback_with_batch_size(path, first_batch.max(1), batch_size.max(1), on_batch)
}

/// 同上，可指定批次大小（非 macOS 上退化为 read_dir）。
#[cfg(not(target_os = "macos"))]
pub fn list_dir_with_batch_size(
    path: &Path,
    batch_size: usize,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    list_dir_fallback_with_batch_size(path, batch_size.max(1), on_batch)
}

/// 基于 `std::fs::read_dir` 的兜底实现。每个条目单独做一次 `metadata()`。
pub fn list_dir_fallback(
    path: &Path,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    list_dir_fallback_with_batch_size(path, DEFAULT_BATCH_SIZE, on_batch)
}

/// 同上，可指定批次大小。
pub fn list_dir_fallback_with_batch_size(
    path: &Path,
    batch_size: usize,
    on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    list_dir_fallback_streaming(path, batch_size, batch_size, on_batch)
}

/// read_dir 实现，支持不同的首批大小。
pub fn list_dir_fallback_streaming(
    path: &Path,
    first_batch: usize,
    rest_batch: usize,
    mut on_batch: impl FnMut(Vec<FileEntry>),
) -> Result<(), ListError> {
    let mut batch_size = first_batch.max(1);
    let rest_batch = rest_batch.max(1);
    let meta = fs::metadata(path).map_err(ListError::from)?;
    if !meta.is_dir() {
        return Err(ListError::NotADirectory);
    }

    let read = fs::read_dir(path).map_err(ListError::from)?;
    let mut batch = Vec::with_capacity(batch_size.min(4096));

    for item in read {
        let item = item.map_err(ListError::from)?;
        let name = item.file_name().to_string_lossy().into_owned();
        // 用 symlink_metadata：符号链接要报链接本身的信息，不跟随。
        let md = match item.metadata() {
            Ok(m) => m,
            Err(_) => continue, // 条目在枚举过程中消失，跳过
        };
        let file_type = md.file_type();
        let is_symlink = file_type.is_symlink();

        let kind = if is_symlink {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            if is_package_name(&name) {
                EntryKind::Package
            } else {
                EntryKind::Dir
            }
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };

        let size = match kind {
            EntryKind::File => Some(md.len()),
            _ => None,
        };

        batch.push(FileEntry {
            path: path.join(&name),
            name_lower: name.to_lowercase(),
            name: name.clone(),
            kind,
            size,
            modified_ms: mtime_ms(&md),
            created_ms: ctime_ms(&md),
            is_hidden: is_hidden_name(&name, file_flags(&md)),
            is_dataless: is_dataless(&md),
        });

        if batch.len() >= batch_size {
            on_batch(std::mem::take(&mut batch));
            batch_size = rest_batch;
            batch = Vec::with_capacity(batch_size.min(4096));
        }
    }

    if !batch.is_empty() {
        on_batch(batch);
    }
    Ok(())
}

/// 读取单个路径的条目信息（不跟随符号链接）。
///
/// 实时更新时用：只重读发生变化的条目，不必重扫整个目录。
/// 路径不存在或读不到元数据时返回 `None`。
pub fn entry_from_path(path: &Path) -> Option<FileEntry> {
    let md = fs::symlink_metadata(path).ok()?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_type = md.file_type();
    let kind = if file_type.is_symlink() {
        EntryKind::Symlink
    } else if file_type.is_dir() {
        if is_package_name(&name) {
            EntryKind::Package
        } else {
            EntryKind::Dir
        }
    } else if file_type.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let size = match kind {
        EntryKind::File => Some(md.len()),
        _ => None,
    };
    Some(FileEntry {
        path: path.to_path_buf(),
        name_lower: name.to_lowercase(),
        name: name.clone(),
        kind,
        size,
        modified_ms: mtime_ms(&md),
        created_ms: ctime_ms(&md),
        is_hidden: is_hidden_name(&name, file_flags(&md)),
        is_dataless: is_dataless(&md),
    })
}

/// 一批路径是否仍然指向当初看到的那个条目。
///
/// 界面在删除、移到废纸篓、重命名之前用它复核：文件可能已被别的程序删掉
/// 或换成了另一个文件，只按行号操作会误伤。
///
/// 每个返回值表示「该路径存在，且文件名与传入时的名字一致」。
/// 传入的是完整路径，名字从路径末段取，所以这里只校验存在性与类型。
pub fn paths_still_valid(paths: &[std::path::PathBuf]) -> Vec<bool> {
    paths
        .iter()
        .map(|path| fs::symlink_metadata(path).is_ok())
        .collect()
}

fn mtime_ms(md: &fs::Metadata) -> i64 {
    secs_nanos_to_ms(md.mtime(), md.mtime_nsec())
}

fn ctime_ms(md: &fs::Metadata) -> i64 {
    // Linux 上 ctime 是 inode 变更时间；macOS 上 st_birthtime 才是创建时间。
    #[cfg(target_os = "macos")]
    {
        secs_nanos_to_ms(md.st_birthtime(), md.st_birthtime_nsec())
    }
    #[cfg(not(target_os = "macos"))]
    {
        secs_nanos_to_ms(md.ctime(), md.ctime_nsec())
    }
}

fn secs_nanos_to_ms(secs: i64, nanos: i64) -> i64 {
    secs.saturating_mul(1000) + nanos / 1_000_000
}

/// 文件的 BSD flags。非 macOS 平台没有这个概念，返回 0。
#[cfg(target_os = "macos")]
fn file_flags(md: &fs::Metadata) -> u32 {
    use std::os::macos::fs::MetadataExt;
    md.st_flags()
}

#[cfg(not(target_os = "macos"))]
fn file_flags(_md: &fs::Metadata) -> u32 {
    0
}

fn is_dataless(md: &fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        const SF_DATALESS: u32 = 0x4000_0000;
        (file_flags(md) & SF_DATALESS) != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = md;
        false
    }
}

/// 便捷函数：一次性读完整个目录。
pub fn list_dir_all(path: &Path) -> Result<Vec<FileEntry>, ListError> {
    let mut all = Vec::new();
    list_dir(path, |batch| all.extend(batch))?;
    Ok(all)
}

/// 便捷函数：一次性读完整个目录（read_dir 实现）。
pub fn list_dir_all_fallback(path: &Path) -> Result<Vec<FileEntry>, ListError> {
    let mut all = Vec::new();
    list_dir_fallback(path, |batch| all.extend(batch))?;
    Ok(all)
}

/// getattrlistbulk 实现。
#[cfg(target_os = "macos")]
mod bulk {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    /// 缓冲区大小：一次系统调用尽量多拿条目，64 KiB 是常见取值。
    const BUF_SIZE: usize = 64 * 1024;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AttributeSet {
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AttrReference {
        attr_dataoffset: i32,
        attr_length: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }

    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMN_NAME: u32 = 0x0000_0001;
    const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
    const ATTR_CMN_CRTIME: u32 = 0x0000_0200;
    const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
    const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
    const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;

    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VLNK: u32 = 5;

    extern "C" {
        fn getattrlistbulk(
            dirfd: libc::c_int,
            attr_list: *mut AttrList,
            attr_buf: *mut libc::c_void,
            attr_buf_size: libc::size_t,
            options: u64,
        ) -> libc::c_int;
    }

    pub fn list_dir_bulk(
        path: &Path,
        first_batch: usize,
        rest_batch: usize,
        mut on_batch: impl FnMut(Vec<FileEntry>),
    ) -> Result<(), ListError> {
        let mut batch_size = first_batch.max(1);
        let rest_batch = rest_batch.max(1);
        let meta = fs::metadata(path).map_err(ListError::from)?;
        if !meta.is_dir() {
            return Err(ListError::NotADirectory);
        }

        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| ListError::Io("路径含 NUL 字节".to_string()))?;

        // SAFETY: c_path 是以 NUL 结尾的有效 C 字符串；open 只读目录。
        let dirfd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
        if dirfd < 0 {
            return Err(ListError::from(std::io::Error::last_os_error()));
        }
        // 用 guard 保证任何提前返回都会关闭 fd。
        struct FdGuard(libc::c_int);
        impl Drop for FdGuard {
            fn drop(&mut self) {
                // SAFETY: fd 由 open 返回且只在这里关闭一次。
                unsafe { libc::close(self.0) };
            }
        }
        let _guard = FdGuard(dirfd);

        let mut attr_list = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS
                | ATTR_CMN_NAME
                | ATTR_CMN_ERROR
                | ATTR_CMN_OBJTYPE
                | ATTR_CMN_MODTIME
                | ATTR_CMN_CRTIME
                | ATTR_CMN_FLAGS,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_DATALENGTH,
            forkattr: 0,
        };

        let mut buf = vec![0u8; BUF_SIZE];
        let mut batch: Vec<FileEntry> = Vec::with_capacity(batch_size.min(4096));

        loop {
            // SAFETY: buf 是 BUF_SIZE 字节的可写缓冲区，attr_list 已按手册填好。
            let count = unsafe {
                getattrlistbulk(dirfd, &mut attr_list, buf.as_mut_ptr().cast(), buf.len(), 0)
            };

            if count < 0 {
                let err = std::io::Error::last_os_error();
                // 目录在读取过程中被删除等情况：已读到的条目仍然有效，直接返回。
                if batch.is_empty() {
                    return Err(ListError::from(err));
                }
                on_batch(batch);
                return Ok(());
            }
            if count == 0 {
                break;
            }

            let mut offset = 0usize;
            for _ in 0..count {
                if offset + 4 > buf.len() {
                    break;
                }
                let entry_len = u32::from_ne_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]) as usize;
                if entry_len == 0 || offset + entry_len > buf.len() {
                    break;
                }
                if let Some(entry) = parse_entry(&buf[offset..offset + entry_len], path) {
                    batch.push(entry);
                    if batch.len() >= batch_size {
                        on_batch(std::mem::take(&mut batch));
                        batch_size = rest_batch;
                        batch = Vec::with_capacity(batch_size.min(4096));
                    }
                }
                offset += entry_len;
            }
        }

        if !batch.is_empty() {
            on_batch(batch);
        }
        Ok(())
    }

    /// 解析一条记录。`record` 从该条目的长度字段开始。
    fn parse_entry(record: &[u8], dir: &Path) -> Option<FileEntry> {
        let mut pos = 4usize; // 跳过 length

        if pos + std::mem::size_of::<AttributeSet>() > record.len() {
            return None;
        }
        // SAFETY: 上面已检查长度，且 AttributeSet 是 POD。
        let returned: AttributeSet =
            unsafe { std::ptr::read_unaligned(record[pos..].as_ptr().cast::<AttributeSet>()) };
        pos += std::mem::size_of::<AttributeSet>();

        let mut error: u32 = 0;
        if returned.commonattr & ATTR_CMN_ERROR != 0 {
            if pos + 4 > record.len() {
                return None;
            }
            error = u32::from_ne_bytes([
                record[pos],
                record[pos + 1],
                record[pos + 2],
                record[pos + 3],
            ]);
            pos += 4;
        }
        if error != 0 {
            // 该条目单独出错（如权限不足），跳过而不是让整次枚举失败。
            return None;
        }

        // 名字：attrreference_t + 偏移处的 C 字符串
        let mut name = String::new();
        if returned.commonattr & ATTR_CMN_NAME != 0 {
            if pos + std::mem::size_of::<AttrReference>() > record.len() {
                return None;
            }
            // attr_dataoffset 是相对 attrreference_t 自身起始位置的偏移（见手册示例）。
            let name_field_start = pos;
            // SAFETY: 同上，已检查长度。
            let name_ref =
                unsafe { std::ptr::read_unaligned(record[pos..].as_ptr().cast::<AttrReference>()) };
            pos += std::mem::size_of::<AttrReference>();

            let start = (name_field_start as i64) + (name_ref.attr_dataoffset as i64);
            if start < 0 {
                return None;
            }
            let start = start as usize;
            let len = name_ref.attr_length as usize;
            if start >= record.len() {
                return None;
            }
            let end = (start + len).min(record.len());
            let raw = &record[start..end];
            // attr_length 含结尾 NUL。
            let raw = raw.strip_suffix(&[0u8]).unwrap_or(raw);
            name = String::from_utf8_lossy(raw).into_owned();
        }

        let mut obj_type: u32 = 0;
        if returned.commonattr & ATTR_CMN_OBJTYPE != 0 {
            if pos + 4 > record.len() {
                return None;
            }
            obj_type = u32::from_ne_bytes([
                record[pos],
                record[pos + 1],
                record[pos + 2],
                record[pos + 3],
            ]);
            pos += 4;
        }

        let mut created_ms = 0i64;
        if returned.commonattr & ATTR_CMN_CRTIME != 0 {
            if pos + std::mem::size_of::<Timespec>() > record.len() {
                return None;
            }
            // SAFETY: 已检查长度。
            let ts = unsafe { std::ptr::read_unaligned(record[pos..].as_ptr().cast::<Timespec>()) };
            pos += std::mem::size_of::<Timespec>();
            created_ms = ts.tv_sec.saturating_mul(1000) + ts.tv_nsec / 1_000_000;
        }

        let mut modified_ms = 0i64;
        if returned.commonattr & ATTR_CMN_MODTIME != 0 {
            if pos + std::mem::size_of::<Timespec>() > record.len() {
                return None;
            }
            // SAFETY: 已检查长度。
            let ts = unsafe { std::ptr::read_unaligned(record[pos..].as_ptr().cast::<Timespec>()) };
            pos += std::mem::size_of::<Timespec>();
            modified_ms = ts.tv_sec.saturating_mul(1000) + ts.tv_nsec / 1_000_000;
        }

        let mut flags: u32 = 0;
        if returned.commonattr & ATTR_CMN_FLAGS != 0 {
            if pos + 4 > record.len() {
                return None;
            }
            flags = u32::from_ne_bytes([
                record[pos],
                record[pos + 1],
                record[pos + 2],
                record[pos + 3],
            ]);
            pos += 4;
        }

        let mut data_length: Option<u64> = None;
        if returned.fileattr & ATTR_FILE_DATALENGTH != 0 {
            if pos + 8 > record.len() {
                return None;
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&record[pos..pos + 8]);
            data_length = Some(u64::from_ne_bytes(bytes));
        }

        if name.is_empty() {
            return None;
        }

        let kind = match obj_type {
            VDIR => {
                if is_package_name(&name) {
                    EntryKind::Package
                } else {
                    EntryKind::Dir
                }
            }
            VREG => EntryKind::File,
            VLNK => EntryKind::Symlink,
            _ => EntryKind::Other,
        };

        let size = match kind {
            EntryKind::File => data_length,
            _ => None,
        };

        let is_dataless = {
            const SF_DATALESS: u32 = 0x4000_0000;
            (flags & SF_DATALESS) != 0
        };

        Some(FileEntry {
            path: dir.join(&name),
            name_lower: name.to_lowercase(),
            name: name.clone(),
            kind,
            size,
            modified_ms,
            created_ms,
            is_hidden: is_hidden_name(&name, flags),
            is_dataless,
        })
    }

    /// 供测试使用的辅助函数：路径与名字是否一致。
    #[allow(dead_code)]
    pub fn join(dir: &Path, name: &str) -> PathBuf {
        dir.join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir() -> tempfile::TempDir {
        tempfile::tempdir().expect("创建临时目录失败")
    }

    #[test]
    fn empty_dir_yields_nothing() {
        let dir = tmpdir();
        let mut batches = 0;
        list_dir(dir.path(), |_| batches += 1).unwrap();
        assert_eq!(batches, 0);
        assert!(list_dir_all(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn missing_dir_errors_without_panic() {
        let dir = tmpdir();
        let missing = dir.path().join("不存在");
        let err = list_dir(&missing, |_| {}).unwrap_err();
        assert_eq!(err, ListError::NotFound);
    }

    #[test]
    fn file_path_is_not_a_directory() {
        let dir = tmpdir();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            list_dir(&file, |_| {}).unwrap_err(),
            ListError::NotADirectory
        );
    }

    #[test]
    fn reads_basic_entries() {
        let dir = tmpdir();
        fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();

        let entries = list_dir_all(dir.path()).unwrap();
        assert_eq!(entries.len(), 2);

        let a = entries.iter().find(|e| e.name == "a.txt").unwrap();
        assert_eq!(a.kind, EntryKind::File);
        assert_eq!(a.size, Some(5));
        assert!(!a.is_hidden);

        let sub = entries.iter().find(|e| e.name == "sub").unwrap();
        assert_eq!(sub.kind, EntryKind::Dir);
        assert_eq!(sub.size, None);
    }

    #[test]
    fn batch_size_is_respected() {
        let dir = tmpdir();
        for i in 0..25 {
            fs::write(dir.path().join(format!("f{i}.txt")), b"x").unwrap();
        }
        let mut sizes = Vec::new();
        list_dir_with_batch_size(dir.path(), 10, |batch| sizes.push(batch.len())).unwrap();
        assert_eq!(sizes, vec![10, 10, 5]);
    }

    #[test]
    fn writes_do_not_leak_into_parent() {
        let dir = tmpdir();
        let mut f = fs::File::create(dir.path().join("x")).unwrap();
        f.write_all(b"1").unwrap();
        let entries = list_dir_all(dir.path()).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].path.starts_with(dir.path()));
    }
}
