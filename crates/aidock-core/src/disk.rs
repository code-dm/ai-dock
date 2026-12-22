//! 磁盘空间：安装前检查剩余空间，统计和清理 AIDock 自己的文件。

use std::io;
use std::path::Path;

/// `path` 所在磁盘上当前用户可用的字节数。路径还不存在时，看最近的上级目录。
pub fn free_space(path: &Path) -> io::Result<u64> {
    let dir = path
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "目录不存在"))?;
    free_space_at(dir)
}

#[cfg(unix)]
fn free_space_at(dir: &Path) -> io::Result<u64> {
    let s = rustix::fs::statvfs(dir)?;
    Ok(s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(windows)]
fn free_space_at(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: 路径以 0 结尾，输出指针有效；不需要的输出按文档传空指针
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// 目录下所有文件的总大小；不跟随符号链接，读不到的部分忽略。
pub fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = path.symlink_metadata() else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |d| d.flatten().map(|e| dir_size(&e.path())).sum())
}

/// 装好这个大小的安装包大约需要的空间：安装包本身，加上解压、安装后的文件。
/// 豆包 918 MB 的安装包装好后占 2.1 GB，合计约为 3.3 倍，其他应用更小。
pub fn space_needed(package: u64) -> u64 {
    package.saturating_mul(7) / 2
}

/// 显示给用户看的大小，例如 `918 MB`、`2.1 GB`。
pub fn human_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1024.0 / 1024.0;
    if mb < 1000.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.1} GB", mb / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_space() {
        let home = tempfile::tempdir().unwrap();
        assert!(free_space(home.path()).unwrap() > 0);
        // 目录还没有创建时也能查
        assert!(free_space(&home.path().join("a/b/c")).unwrap() > 0);

        std::fs::create_dir(home.path().join("d")).unwrap();
        std::fs::write(home.path().join("d/x"), [0u8; 100]).unwrap();
        std::fs::write(home.path().join("y"), [0u8; 23]).unwrap();
        assert_eq!(dir_size(home.path()), 123);
        assert_eq!(dir_size(&home.path().join("nope")), 0);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(human_size(918 * 1024 * 1024), "918 MB");
        assert_eq!(human_size(2150 * 1024 * 1024), "2.1 GB");
    }
}
