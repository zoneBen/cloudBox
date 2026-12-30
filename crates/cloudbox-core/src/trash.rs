//! 回收站：同卷重命名移动、元数据侧车、彻底删除与恢复辅助。

use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use cloudbox_proto::paths::{RelPath, RemotePath};
use cloudbox_proto::traits::{write_small_file, RemoteFs};
use serde_json::{json, Value};

use crate::domain::{EntryKind, TrashOrigin, TrashSide};
use crate::error::{codes, CoreError, Result};

/// 生成回收站容器名：`<UTC yyyymmddThhmmssZ>-<6位随机>`。
pub fn new_trash_id(now_ms: i64) -> String {
    let ts = format_ts_compact(now_ms);
    let simple = uuid::Uuid::now_v7().simple().to_string();
    format!("{ts}-{}", &simple[..6])
}

pub fn format_ts_compact(now_ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_default();
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

/// 恢复时目标被占用 → `<stem>.restored-<ts>.<ext>`（目录/无扩展名追加 `-restored-<ts>`）。
pub fn restored_file_name(name: &str, ts: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}.restored-{ts}.{ext}")
        }
        _ => format!("{name}-restored-{ts}"),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn trash_meta_json(
    trash_id: &str,
    task_id: &str,
    side: TrashSide,
    origin: TrashOrigin,
    rel: &RelPath,
    kind: EntryKind,
    size_bytes: u64,
    deleted_at: i64,
) -> Value {
    json!({
        "version": 1,
        "trash_id": trash_id,
        "task_id": task_id,
        "side": side.as_str(),
        "origin": origin.as_str(),
        "original_rel_path": rel.as_str(),
        "kind": if kind == EntryKind::Dir { "dir" } else { "file" },
        "size_bytes": size_bytes,
        "sha256": null,
        "deleted_at": deleted_at,
    })
}

/// 本地回收站中某条目的路径。
pub fn local_trash_path(root: &Path, trash_dir: &str, trash_id: &str, rel: &RelPath) -> PathBuf {
    rel.to_local(&root.join(trash_dir).join(trash_id))
}

/// 远端回收站容器路径 `<base>/{trash_dir}/{trash_id}`。
pub fn remote_trash_container(base: &RemotePath, trash_dir: &str, trash_id: &str) -> RemotePath {
    if base.is_root() {
        RemotePath::new(&format!("/{trash_dir}/{trash_id}")).expect("回收站路径合法")
    } else {
        RemotePath::new(&format!("{}/{trash_dir}/{trash_id}", base.as_str()))
            .expect("回收站路径合法")
    }
}

/// 远端回收站中某条目的路径。
pub fn remote_trash_path(
    base: &RemotePath,
    trash_dir: &str,
    trash_id: &str,
    rel: &RelPath,
) -> RemotePath {
    remote_trash_container(base, trash_dir, trash_id).join_rel(rel)
}

fn write_meta_local(container_dir: &Path, meta: &Value) -> Result<()> {
    std::fs::create_dir_all(container_dir)?;
    let path = container_dir.join(".cloudbox-meta.json");
    std::fs::write(&path, serde_json::to_vec_pretty(meta)?)?;
    Ok(())
}

/// 递归复制目录（重命名跨卷时的回退）。
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 删除本地路径（文件或目录）。
pub fn remove_local_path(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn move_with_fallback(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            // 跨卷回退：复制后删除源
            let meta = std::fs::symlink_metadata(src)?;
            if meta.is_dir() {
                copy_dir_recursive(src, dst)?;
                std::fs::remove_dir_all(src)?;
            } else {
                std::fs::copy(src, dst)?;
                std::fs::remove_file(src)?;
            }
            let _ = e;
            Ok(())
        }
    }
}

/// 本地文件/目录移入本地回收站。
pub fn trash_local(
    root: &Path,
    rel: &RelPath,
    trash_dir: &str,
    trash_id: &str,
    meta: &Value,
) -> Result<()> {
    let src = rel.to_local(root);
    if !src.exists() {
        return Err(CoreError::new(
            codes::TRASH_ITEM_MISSING,
            format!("待删除的本地条目不存在: {rel}"),
        ));
    }
    let container = root.join(trash_dir).join(trash_id);
    let dst = local_trash_path(root, trash_dir, trash_id, rel);
    move_with_fallback(&src, &dst)?;
    write_meta_local(&container, meta)?;
    Ok(())
}

/// 远端文件/目录移入远端回收站（服务器端 rename，不消耗流量）。
pub async fn trash_remote(
    remote: &dyn RemoteFs,
    base: &RemotePath,
    rel: &RelPath,
    trash_dir: &str,
    trash_id: &str,
    meta: &Value,
) -> Result<()> {
    let container = remote_trash_container(base, trash_dir, trash_id);
    let dst = remote_trash_path(base, trash_dir, trash_id, rel);
    remote.create_dir_all(&container).await?;
    if let Some(parent) = dst.parent() {
        if parent != container {
            remote.create_dir_all(&parent).await?;
        }
    }
    let src = base.join_rel(rel);
    remote.rename(&src, &dst, false).await?;
    let meta_bytes = bytes::Bytes::from(serde_json::to_vec_pretty(meta)?);
    let meta_tmp = container
        .join(".cloudbox-meta.json.tmp")
        .expect("合法文件名");
    let meta_dest = container.join(".cloudbox-meta.json").expect("合法文件名");
    write_small_file(remote, &meta_tmp, &meta_dest, meta_bytes).await?;
    Ok(())
}

/// 递归删除远端目录下的全部内容（先文件后目录，自底向上）。
pub async fn delete_remote_tree(remote: &dyn RemoteFs, dir: &RemotePath) -> Result<()> {
    let mut dirs = vec![dir.clone()];
    let mut files = Vec::new();
    let mut idx = 0;
    while idx < dirs.len() {
        let cur = dirs[idx].clone();
        idx += 1;
        match remote.list(&cur).await {
            Ok(entries) => {
                for m in entries {
                    if m.is_dir() {
                        dirs.push(m.path);
                    } else {
                        files.push(m.path);
                    }
                }
            }
            Err(e) => {
                let ce: CoreError = e.into();
                if ce.is(codes::REMOTE_ERROR) && ce.message.contains("NOT_FOUND") {
                    continue;
                }
                return Err(ce);
            }
        }
    }
    for f in files.iter().rev() {
        match remote.delete_file(f).await {
            Ok(()) => {}
            Err(cloudbox_proto::ProtoError::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    for d in dirs.iter().rev() {
        match remote.delete_dir(d).await {
            Ok(()) => {}
            Err(cloudbox_proto::ProtoError::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// 彻底删除远端回收站中的某个条目及其容器（元数据 + 空容器目录）。
pub async fn purge_remote_trash_item(
    remote: &dyn RemoteFs,
    base: &RemotePath,
    trash_dir: &str,
    trash_id: &str,
    rel: &RelPath,
    kind: EntryKind,
) -> Result<()> {
    let container = remote_trash_container(base, trash_dir, trash_id);
    let item = remote_trash_path(base, trash_dir, trash_id, rel);
    match kind {
        EntryKind::File => match remote.delete_file(&item).await {
            Ok(()) => {}
            Err(cloudbox_proto::ProtoError::NotFound(_)) => {}
            Err(e) => return Err(e.into()),
        },
        EntryKind::Dir => {
            if remote.stat(&item).await?.is_some() {
                delete_remote_tree(remote, &item).await?;
            }
        }
    }
    let meta = container.join(".cloudbox-meta.json").expect("合法文件名");
    match remote.delete_file(&meta).await {
        Ok(()) => {}
        Err(cloudbox_proto::ProtoError::NotFound(_)) => {}
        Err(e) => return Err(e.into()),
    }
    match remote.delete_dir(&container).await {
        Ok(()) => {}
        Err(cloudbox_proto::ProtoError::NotFound(_)) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// 彻底删除本地回收站中的一个条目及容器。
pub fn purge_local_trash_item(
    root: &Path,
    trash_dir: &str,
    trash_id: &str,
    rel: &RelPath,
) -> Result<()> {
    let container = root.join(trash_dir).join(trash_id);
    let item = local_trash_path(root, trash_dir, trash_id, rel);
    remove_local_path(&item)?;
    let _ = std::fs::remove_file(container.join(".cloudbox-meta.json"));
    let _ = std::fs::remove_dir(&container);
    Ok(())
}

/// 恢复本地条目：`src`（回收站中）→ `dest`。调用方先解决冲突并确定 `dest`。
pub fn restore_local_item(src: &Path, dest: &Path) -> Result<()> {
    if !src.exists() {
        return Err(CoreError::new(
            codes::TRASH_ITEM_MISSING,
            "回收站中的文件已不存在",
        ));
    }
    move_with_fallback(src, dest)?;
    // 清理空的回收站容器
    if let Some(container) = src.parent().or_else(|| src.parent()) {
        let _ = std::fs::remove_file(container.join(".cloudbox-meta.json"));
        let _ = std::fs::remove_dir(container);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cb-trash-{tag}-{}", uuid::Uuid::now_v7().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn trash_id_and_ts_formats() {
        // 2026-12-30T08:00:00Z = 1798617600000
        assert_eq!(format_ts_compact(1_798_617_600_000), "20261230T080000Z");
        let id = new_trash_id(1_798_617_600_000);
        assert!(id.starts_with("20261230T080000Z-"));
        assert_eq!(id.len(), "20261230T080000Z-".len() + 6);
    }

    #[test]
    fn restored_name_keeps_extension() {
        assert_eq!(restored_file_name("a.txt", "T"), "a.restored-T.txt");
        assert_eq!(restored_file_name("README", "T"), "README-restored-T");
    }

    #[test]
    fn trash_local_file_and_purge() {
        let root = temp_root("file");
        std::fs::write(root.join("f.txt"), b"hello").unwrap();
        let rel = RelPath::new("f.txt").unwrap();
        let id = new_trash_id(0);
        let meta = trash_meta_json(
            &id,
            "t1",
            TrashSide::Local,
            TrashOrigin::LocalDelete,
            &rel,
            EntryKind::File,
            5,
            0,
        );
        trash_local(&root, &rel, ".cloudbox-trash", &id, &meta).unwrap();
        assert!(!root.join("f.txt").exists());
        let trashed = local_trash_path(&root, ".cloudbox-trash", &id, &rel);
        assert_eq!(std::fs::read(&trashed).unwrap(), b"hello");
        assert!(root
            .join(".cloudbox-trash")
            .join(&id)
            .join(".cloudbox-meta.json")
            .exists());
        purge_local_trash_item(&root, ".cloudbox-trash", &id, &rel).unwrap();
        assert!(!trashed.exists());
        assert!(!root.join(".cloudbox-trash").join(&id).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trash_local_nested_and_restore() {
        let root = temp_root("nested");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/c.txt"), b"x").unwrap();
        let rel = RelPath::new("a/b/c.txt").unwrap();
        let id = new_trash_id(0);
        let meta = trash_meta_json(
            &id,
            "t1",
            TrashSide::Local,
            TrashOrigin::RemoteDelete,
            &rel,
            EntryKind::File,
            1,
            0,
        );
        trash_local(&root, &rel, ".cloudbox-trash", &id, &meta).unwrap();
        assert!(!root.join("a/b/c.txt").exists());
        let trashed = local_trash_path(&root, ".cloudbox-trash", &id, &rel);
        let dest = rel.to_local(&root);
        restore_local_item(&trashed, &dest).unwrap();
        assert_eq!(std::fs::read(root.join("a/b/c.txt")).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_trash_paths() {
        let rel = RelPath::new("docs/a.txt").unwrap();
        assert_eq!(
            remote_trash_path(&RemotePath::root(), ".cloudbox-trash", "T1", &rel).as_str(),
            "/.cloudbox-trash/T1/docs/a.txt"
        );
        assert_eq!(
            remote_trash_container(&RemotePath::root(), ".cloudbox-trash", "T1").as_str(),
            "/.cloudbox-trash/T1"
        );
        let base = RemotePath::new("/backup").unwrap();
        assert_eq!(
            remote_trash_path(&base, ".cloudbox-trash", "T1", &rel).as_str(),
            "/backup/.cloudbox-trash/T1/docs/a.txt"
        );
    }
}
