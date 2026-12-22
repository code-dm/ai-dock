//! 解压 tar.gz 与 zip。两者都拒绝写到目标目录之外的条目（`..`、绝对路径）。

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// 解压 `.tar.gz` 到 `dest`，保留可执行权限与软链接。
pub fn extract_tar_gz(archive: &Path, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(File::open(archive)?));
    ar.set_preserve_permissions(true);
    ar.set_overwrite(true);
    for entry in ar.entries()? {
        let mut entry = entry?;
        // unpack_in 会跳过目标目录之外的路径，返回 false；这里把它当作错误，避免静默丢文件
        if !entry.unpack_in(dest)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("压缩包含有不安全的路径：{}", entry.path()?.display()),
            ));
        }
    }
    Ok(())
}

/// 解压 `.zip` 到 `dest`。
pub fn extract_zip(archive: &Path, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(io::Error::other)?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(io::Error::other)?;
        let Some(rel) = file.enclosed_name() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "压缩包含有不安全的路径：{}",
                    file.name().map(|n| n.into_owned()).unwrap_or_default()
                ),
            ));
        };
        let out = dest.join(rel);
        if file.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut w = File::create(&out)?;
        io::copy(&mut file, &mut w)?;
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

/// 解压后目录中唯一的子目录（例如 `node-v26.15.1-darwin-arm64/`）。
pub fn single_top_dir(dir: &Path) -> io::Result<PathBuf> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "压缩包的结构与预期不符：顶层有文件",
            ));
        }
    }
    match dirs.len() {
        1 => Ok(dirs.remove(0)),
        n => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("压缩包的结构与预期不符：顶层有 {n} 个目录"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn tar_gz(path: &Path, entries: &[(&str, &[u8], u32)]) {
        let gz = flate2::write::GzEncoder::new(File::create(path).unwrap(), Default::default());
        let mut b = tar::Builder::new(gz);
        for (name, data, mode) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(*mode);
            h.set_entry_type(tar::EntryType::Regular);
            // 直接写入原始路径（绕过 set_path 的检查），用来构造恶意压缩包
            let raw = &mut h.as_old_mut().name;
            raw[..name.len()].copy_from_slice(name.as_bytes());
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn extracts_tar_gz_with_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let ar = dir.path().join("a.tar.gz");
        tar_gz(
            &ar,
            &[
                ("node-v1/bin/node", b"bin", 0o755),
                ("node-v1/README.md", b"doc", 0o644),
            ],
        );
        let out = dir.path().join("out");
        extract_tar_gz(&ar, &out).unwrap();
        let top = single_top_dir(&out).unwrap();
        assert!(top.ends_with("node-v1"));
        assert_eq!(std::fs::read(top.join("bin/node")).unwrap(), b"bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(top.join("bin/node"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111);
        }
    }

    #[test]
    fn rejects_tar_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let ar = dir.path().join("a.tar.gz");
        tar_gz(&ar, &[("../evil", b"x", 0o644)]);
        let out = dir.path().join("out");
        assert!(extract_tar_gz(&ar, &out).is_err());
        assert!(!dir.path().join("evil").exists());
    }

    #[test]
    fn extracts_zip_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let ar = dir.path().join("a.zip");
        {
            let mut z = zip::ZipWriter::new(File::create(&ar).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            z.add_directory("node-v1/", opts).unwrap();
            z.start_file("node-v1/node.exe", opts).unwrap();
            z.write_all(b"exe").unwrap();
            z.finish().unwrap();
        }
        let out = dir.path().join("out");
        extract_zip(&ar, &out).unwrap();
        assert_eq!(
            std::fs::read(single_top_dir(&out).unwrap().join("node.exe")).unwrap(),
            b"exe"
        );

        let bad = dir.path().join("bad.zip");
        {
            let mut z = zip::ZipWriter::new(File::create(&bad).unwrap());
            z.start_file("../evil", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
        }
        assert!(extract_zip(&bad, &dir.path().join("out2")).is_err());
        assert!(!dir.path().join("evil").exists());
    }

    #[test]
    fn single_top_dir_requires_exactly_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::create_dir(dir.path().join("b")).unwrap();
        assert!(single_top_dir(dir.path()).is_err());
    }
}
