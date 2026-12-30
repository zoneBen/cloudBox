//! 扫描：构建本地 / 远端快照与忽略集合（保留目录、被过滤项不参与决策但保护基线不被误删）。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use cloudbox_proto::model::EntryKind;
use cloudbox_proto::paths::{RelPath, RemotePath};
use cloudbox_proto::traits::RemoteFs;
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::domain::{FilterConfig, SideSnap};
use crate::error::{CoreError, Result};

pub const MTIME_TOLERANCE_MS: i64 = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_ms: i64,
    pub etag: Option<String>,
    pub hash: Option<String>,
}

impl Snapshot {
    pub fn file(size: u64, mtime_ms: i64, etag: Option<String>, hash: Option<String>) -> Self {
        Self {
            kind: EntryKind::File,
            size,
            mtime_ms,
            etag,
            hash,
        }
    }
    pub fn dir(mtime_ms: i64) -> Self {
        Self {
            kind: EntryKind::Dir,
            size: 0,
            mtime_ms,
            etag: None,
            hash: None,
        }
    }
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
    pub fn to_side(&self) -> SideSnap {
        SideSnap {
            size: self.size,
            mtime_ms: self.mtime_ms,
            etag: self.etag.clone(),
            hash: self.hash.clone(),
        }
    }
}

pub struct FilterSet {
    exclude: GlobSet,
    include: GlobSet,
    has_include: bool,
    pub max_file_bytes: Option<u64>,
    pub follow_symlinks: bool,
    pub verify_content: bool,
    pub sync_empty_dirs: bool,
}

impl FilterSet {
    pub fn new(cfg: &FilterConfig) -> Result<Self> {
        let build = |patterns: &[String], what: &str| -> Result<GlobSet> {
            let mut b = GlobSetBuilder::new();
            for p in patterns {
                let glob = Glob::new(p).map_err(|e| {
                    CoreError::validation(format!("{what} 过滤器模式非法 {p:?}: {e}"))
                })?;
                b.add(glob);
            }
            b.build()
                .map_err(|e| CoreError::validation(format!("{what} 过滤器构建失败: {e}")))
        };
        let exclude = build(&cfg.exclude, "exclude")?;
        let include = build(&cfg.include, "include")?;
        Ok(Self {
            exclude,
            include,
            has_include: !cfg.include.is_empty(),
            max_file_bytes: cfg.max_file_bytes,
            follow_symlinks: cfg.follow_symlinks,
            verify_content: cfg.verify_content,
            sync_empty_dirs: cfg.sync_empty_dirs,
        })
    }

    pub fn allows(&self, rel: &RelPath) -> bool {
        let s = rel.as_str();
        if self.exclude.is_match(s) {
            return false;
        }
        if self.has_include && !self.include.is_match(s) {
            return false;
        }
        true
    }

    pub fn allows_size(&self, size: u64) -> bool {
        match self.max_file_bytes {
            Some(max) => size <= max,
            None => true,
        }
    }
}

/// 被忽略的路径集合：忽略文件本身，或忽略目录下的整棵子树。
#[derive(Debug, Default, Clone)]
pub struct IgnoredSet {
    pub files: BTreeSet<RelPath>,
    pub dirs: BTreeSet<RelPath>,
}

impl IgnoredSet {
    pub fn mark_file(&mut self, rel: RelPath) {
        self.files.insert(rel);
    }
    pub fn mark_dir(&mut self, rel: RelPath) {
        self.dirs.insert(rel);
    }
    pub fn is_ignored(&self, rel: &RelPath) -> bool {
        if self.files.contains(rel) {
            return true;
        }
        if self.dirs.contains(rel) {
            return true;
        }
        let mut cur = rel.parent();
        while let Some(p) = cur {
            if self.dirs.contains(&p) {
                return true;
            }
            cur = p.parent();
        }
        false
    }
}

#[derive(Debug, Default)]
pub struct LocalScan {
    pub entries: BTreeMap<RelPath, Snapshot>,
    pub ignored: IgnoredSet,
}

#[derive(Debug, Default)]
pub struct RemoteScan {
    pub entries: BTreeMap<RelPath, Snapshot>,
    pub ignored: IgnoredSet,
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn system_time_ms(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 扫描本地根目录。保留目录（回收站/临时文件）永不进入快照。
pub fn scan_local(
    root: &Path,
    filters: &FilterSet,
    trash_dir: &str,
    part_dir: &str,
) -> Result<LocalScan> {
    if !root.is_dir() {
        return Err(CoreError::validation(format!(
            "本地同步目录不存在或不是目录: {}",
            root.display()
        )));
    }
    let mut out = LocalScan::default();

    // 保留目录：无论是否存在于磁盘都标记为忽略子树
    for reserved in [trash_dir, part_dir] {
        if let Ok(rp) = RelPath::new(reserved) {
            out.ignored.mark_dir(rp);
        }
    }

    let walker = WalkDir::new(root)
        .follow_links(filters.follow_symlinks)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 1 {
                if let Some(name) = e.file_name().to_str() {
                    if name == trash_dir || name == part_dir {
                        return false;
                    }
                }
            }
            true
        });

    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(path = ?e.path(), error = %e, "本地扫描条目出错，已跳过");
                continue;
            }
        };
        let Some(rel) = RelPath::from_local(root, entry.path()) else {
            continue;
        };
        let ft = entry.file_type();
        // 不跟随符号链接时跳过符号链接（保护其基线）
        if ft.is_symlink() {
            if ft.is_dir() {
                out.ignored.mark_dir(rel);
            } else {
                out.ignored.mark_file(rel);
            }
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(path = %entry.path().display(), error = %e, "读取本地条目元数据失败");
                continue;
            }
        };
        if ft.is_dir() {
            if !filters.sync_empty_dirs {
                // 仍扫描目录以保证文件上传时父目录可用，但空目录由规划阶段剪枝（v1 简化为总是同步目录）
            }
            if !filters.allows(&rel) {
                out.ignored.mark_dir(rel);
                continue;
            }
            let mtime = meta.modified().map(system_time_ms).unwrap_or(0);
            out.entries.insert(rel, Snapshot::dir(mtime));
        } else if ft.is_file() {
            if !filters.allows(&rel) {
                out.ignored.mark_file(rel);
                continue;
            }
            let size = meta.len();
            if !filters.allows_size(size) {
                out.ignored.mark_file(rel);
                continue;
            }
            let mtime = meta.modified().map(system_time_ms).unwrap_or(0);
            let hash = if filters.verify_content {
                match sha256_file(entry.path()) {
                    Ok(h) => Some(h),
                    Err(e) => {
                        tracing::warn!(path = %entry.path().display(), error = %e, "计算本地哈希失败");
                        None
                    }
                }
            } else {
                None
            };
            out.entries
                .insert(rel, Snapshot::file(size, mtime, None, hash));
        }
    }
    Ok(out)
}

/// 相对任务远端根计算条目相对路径。
fn rel_from_base(base: &RemotePath, path: &RemotePath) -> Option<RelPath> {
    let bs = base.as_str();
    let ps = path.as_str();
    if ps == bs {
        return None;
    }
    let prefix = if bs == "/" {
        "/".to_string()
    } else {
        format!("{bs}/")
    };
    let rest = ps.strip_prefix(&prefix)?;
    RelPath::new(rest).ok()
}

/// 递归扫描任务远端根目录（BFS）。返回的 `RelPath` 相对 `base`。
pub async fn scan_remote(
    remote: &dyn RemoteFs,
    base: &RemotePath,
    filters: &FilterSet,
    trash_dir: &str,
    part_dir: &str,
) -> Result<RemoteScan> {
    let mut out = RemoteScan::default();
    let mut queue: VecDeque<RemotePath> = VecDeque::new();
    queue.push_back(base.clone());

    while let Some(dir) = queue.pop_front() {
        let items = match remote.list(&dir).await {
            Ok(items) => items,
            // 目录不存在（含任务远端根尚未创建）按空目录处理
            Err(cloudbox_proto::ProtoError::NotFound(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        for meta in items {
            let Some(rel) = rel_from_base(base, &meta.path) else {
                continue;
            };
            if meta.is_dir() {
                // 任务根级保留目录
                let at_task_root = meta.path.parent().as_ref() == Some(base);
                if at_task_root && (rel.as_str() == trash_dir || rel.as_str() == part_dir) {
                    out.ignored.mark_dir(rel);
                    continue;
                }
                if !filters.allows(&rel) {
                    out.ignored.mark_dir(rel);
                    continue;
                }
                out.entries.insert(rel, Snapshot::dir(meta.mtime_ms));
                queue.push_back(meta.path);
            } else {
                if !filters.allows(&rel) {
                    out.ignored.mark_file(rel);
                    continue;
                }
                if !filters.allows_size(meta.size) {
                    out.ignored.mark_file(rel);
                    continue;
                }
                out.entries.insert(
                    rel,
                    Snapshot::file(meta.size, meta.mtime_ms, meta.etag, None),
                );
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloudbox_proto::fake::FakeRemoteFs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cb-scan-{tag}-{}", uuid::Uuid::now_v7().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn scan_local_skips_reserved_and_excluded_and_marks_ignored() {
        let root = temp_dir("local");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), b"hello").unwrap();
        std::fs::write(root.join("sub/b.log"), b"log").unwrap();
        std::fs::create_dir_all(root.join(".cloudbox-trash/T1")).unwrap();
        std::fs::write(root.join(".cloudbox-trash/T1/x.txt"), b"x").unwrap();
        std::fs::create_dir_all(root.join(".cloudbox-part")).unwrap();
        std::fs::write(root.join(".cloudbox-part/p.part"), b"p").unwrap();
        std::fs::write(root.join("big.bin"), vec![0u8; 100]).unwrap();

        let cfg = FilterConfig {
            exclude: {
                let mut v = crate::domain::default_excludes();
                v.push("**/*.log".to_string());
                v
            },
            max_file_bytes: Some(50),
            ..FilterConfig::default()
        };
        let filters = FilterSet::new(&cfg).unwrap();
        let scan = scan_local(&root, &filters, ".cloudbox-trash", ".cloudbox-part").unwrap();

        let keys: Vec<String> = scan.entries.keys().map(|k| k.to_string()).collect();
        assert_eq!(keys, vec!["a.txt", "sub"]); // 空目录 sub 保留
        assert!(scan.ignored.is_ignored(&RelPath::new("sub/b.log").unwrap()));
        assert!(scan.ignored.is_ignored(&RelPath::new("big.bin").unwrap()));
        assert!(scan
            .ignored
            .is_ignored(&RelPath::new(".cloudbox-trash/T1/x.txt").unwrap()));
        assert!(scan
            .ignored
            .is_ignored(&RelPath::new(".cloudbox-part/p.part").unwrap()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn filter_include_and_exclude() {
        let cfg = FilterConfig {
            include: vec!["docs/**".into()],
            exclude: vec!["**/*.tmp".into()],
            ..FilterConfig::default()
        };
        let f = FilterSet::new(&cfg).unwrap();
        assert!(f.allows(&RelPath::new("docs/a.md").unwrap()));
        assert!(!f.allows(&RelPath::new("other/a.md").unwrap()));
        assert!(!f.allows(&RelPath::new("docs/a.tmp").unwrap()));
    }

    #[test]
    fn invalid_glob_rejected() {
        let cfg = FilterConfig {
            exclude: vec!["[".into()],
            ..FilterConfig::default()
        };
        assert!(FilterSet::new(&cfg).is_err());
    }

    #[tokio::test]
    async fn scan_remote_bfs_and_skips_reserved() {
        let remote = FakeRemoteFs::new();
        remote.seed_dir("/docs");
        remote.seed_file("/a.txt", b"hello", 1000);
        remote.seed_file("/docs/b.txt", b"world!", 2000);
        remote.seed_file("/.cloudbox-trash/T1/old.txt", b"old", 3000);
        remote.seed_file("/.cloudbox-part/x.part", b"p", 3000);

        let filters = FilterSet::new(&FilterConfig::default()).unwrap();
        let scan = scan_remote(
            &remote,
            &RemotePath::root(),
            &filters,
            ".cloudbox-trash",
            ".cloudbox-part",
        )
        .await
        .unwrap();
        let keys: Vec<String> = scan.entries.keys().map(|k| k.to_string()).collect();
        assert_eq!(keys, vec!["a.txt", "docs", "docs/b.txt"]);
        assert!(scan
            .ignored
            .is_ignored(&RelPath::new(".cloudbox-trash/T1/old.txt").unwrap()));
        assert!(scan
            .ignored
            .is_ignored(&RelPath::new(".cloudbox-part/x.part").unwrap()));
        assert_eq!(scan.entries[&RelPath::new("docs/b.txt").unwrap()].size, 6);
    }

    #[tokio::test]
    async fn scan_remote_respects_task_base_path() {
        let remote = FakeRemoteFs::new();
        remote.seed_file("/backup/a.txt", b"a", 1000);
        remote.seed_file("/backup/.cloudbox-trash/T/old.txt", b"o", 1000);
        remote.seed_file("/outside.txt", b"z", 1000);
        let filters = FilterSet::new(&FilterConfig::default()).unwrap();
        let base = RemotePath::new("/backup").unwrap();
        let scan = scan_remote(
            &remote,
            &base,
            &filters,
            ".cloudbox-trash",
            ".cloudbox-part",
        )
        .await
        .unwrap();
        let keys: Vec<String> = scan.entries.keys().map(|k| k.to_string()).collect();
        assert_eq!(keys, vec!["a.txt"]);
        assert!(scan
            .ignored
            .is_ignored(&RelPath::new(".cloudbox-trash/T/old.txt").unwrap()));
    }
}
