use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};
use tempfile::NamedTempFile;

struct Download {
    file: NamedTempFile,
    path: PathBuf,
    size: u32,
    written: u32,
}

static FILES: LazyLock<Mutex<HashMap<String, Download>>> = LazyLock::new(Mutex::default);

pub fn begin(id: &str, path: PathBuf, size: u32) -> Result<(), String> {
    if !path.is_absolute() || size > 512 * 1024 * 1024 || path.file_name().is_none() {
        return Err("保存路径或文件大小无效".into());
    }
    if path.symlink_metadata().is_ok() {
        return Err("目标已存在，请选择新文件名".into());
    }
    let mut files = FILES.lock().map_err(|_| "下载状态不可用")?;
    if files.len() >= 8 || files.contains_key(id) {
        return Err("下载任务已存在或过多".into());
    }
    let file = NamedTempFile::new_in(path.parent().ok_or("保存路径无效")?)
        .map_err(|_| "无法创建本地临时文件")?;
    files.insert(
        id.to_owned(),
        Download {
            file,
            path,
            size,
            written: 0,
        },
    );
    Ok(())
}

pub fn append(id: &str, offset: u32, data: &str) -> Result<(), String> {
    if data.is_empty() || data.len() > 800_000 {
        return Err("下载分块大小无效".into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| "下载分块无效")?;
    let mut files = FILES.lock().map_err(|_| "下载状态不可用")?;
    let d = files.get_mut(id).ok_or("下载任务不存在")?;
    if offset != d.written || bytes.len() > (d.size - d.written) as usize {
        return Err("下载分块位置或长度错误".into());
    }
    if d.file.write_all(&bytes).is_err() {
        files.remove(id);
        return Err("本地文件写入失败，请检查磁盘空间".into());
    }
    d.written += bytes.len() as u32;
    Ok(())
}

pub fn end(id: &str, commit: bool) -> Result<(), String> {
    let d = FILES.lock().map_err(|_| "下载状态不可用")?.remove(id);
    if !commit {
        return Ok(());
    }
    let d = d.ok_or("下载任务不存在")?;
    if d.written != d.size {
        return Err("文件未下载完整".into());
    }
    d.file
        .as_file()
        .sync_all()
        .map_err(|_| "下载内容无法落盘")?;
    d.file
        .persist_noclobber(d.path)
        .map_err(|_| "无法保存文件，请检查路径及同名文件")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_publishes_complete_verified_files_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.txt");
        begin("first", path.clone(), 3).unwrap();
        assert!(append("first", 1, "YWJj").is_err());
        assert!(end("first", true).is_err());
        assert!(!path.exists());
        begin("second", path.clone(), 3).unwrap();
        append("second", 0, "YWJj").unwrap();
        assert!(!path.exists());
        end("second", true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        assert!(begin("third", path, 0).is_err());
        let other = dir.path().join("other.txt");
        begin("fourth", other.clone(), 0).unwrap();
        std::fs::write(&other, "existing").unwrap();
        assert!(end("fourth", true).is_err());
        assert_eq!(std::fs::read(&other).unwrap(), b"existing");
        begin("cancel", dir.path().join("abort"), 3).unwrap();
        end("cancel", false).unwrap();
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    }
}
