//! 规范化路径：任务内相对路径 [`RelPath`] 与远端根相对路径 [`RemotePath`]。

use std::fmt;
use std::path::{Component, Path, PathBuf};

use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// 路径中需要百分号编码的字符（保留 `/` 由调用方逐段处理）。
const PATH_SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

const MAX_SEGMENT_LEN: usize = 255;
const MAX_PATH_LEN: usize = 4000;

fn invalid(msg: impl Into<String>) -> ProtoError {
    ProtoError::Protocol(format!("非法路径: {}", msg.into()))
}

/// 规范化相对路径：POSIX `/` 分隔、无首尾 `/`、无 `.`/`..`/空段。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelPath(String);

impl RelPath {
    pub fn new(raw: &str) -> Result<Self, ProtoError> {
        if raw.is_empty() {
            return Err(invalid("路径为空"));
        }
        if raw.len() > MAX_PATH_LEN {
            return Err(invalid("路径过长"));
        }
        if raw.starts_with('/') || raw.ends_with('/') {
            return Err(invalid("相对路径不能以 / 开头或结尾"));
        }
        if raw.contains('\\') || raw.contains('\0') {
            return Err(invalid("包含非法分隔符或空字节"));
        }
        for seg in raw.split('/') {
            validate_segment(seg)?;
        }
        Ok(Self(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    pub fn parent(&self) -> Option<RelPath> {
        self.0.rsplit_once('/').map(|(p, _)| RelPath(p.to_string()))
    }

    pub fn join(&self, name: &str) -> Result<RelPath, ProtoError> {
        validate_segment(name)?;
        let joined = format!("{}/{}", self.0, name);
        if joined.len() > MAX_PATH_LEN {
            return Err(invalid("路径过长"));
        }
        Ok(Self(joined))
    }

    pub fn depth(&self) -> usize {
        self.0.split('/').count()
    }

    /// 拼接本地根目录。
    pub fn to_local(&self, root: &Path) -> PathBuf {
        let mut p = root.to_path_buf();
        for seg in self.segments() {
            p.push(seg);
        }
        p
    }

    /// 从本地绝对路径提取相对路径（必须位于 root 下且只含普通段）。
    pub fn from_local(root: &Path, path: &Path) -> Option<RelPath> {
        let rel = path.strip_prefix(root).ok()?;
        let mut parts = Vec::new();
        for c in rel.components() {
            match c {
                Component::Normal(s) => parts.push(s.to_str()?.to_string()),
                _ => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        RelPath::new(&parts.join("/")).ok()
    }

    pub fn to_remote(&self) -> RemotePath {
        RemotePath(format!("/{}", self.0))
    }

    /// 目录判断前缀（按段比较）。
    pub fn starts_with(&self, other: &RelPath) -> bool {
        self.0 == other.0 || self.0.starts_with(&format!("{}/", other.0))
    }

    /// keep_both 冲突副本名：`<stem>.conflict-<tag>-<ts>.<ext>`。
    pub fn conflict_name(&self, tag: &str, ts: &str) -> Result<RelPath, ProtoError> {
        let parent = self.parent();
        let name = self.file_name();
        let new_name = conflict_file_name(name, tag, ts);
        match parent {
            Some(p) => p.join(&new_name),
            None => RelPath::new(&new_name),
        }
    }
}

/// 生成冲突文件名。目录/无扩展名文件直接追加后缀。
pub fn conflict_file_name(name: &str, tag: &str, ts: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}.conflict-{tag}-{ts}.{ext}")
        }
        _ => format!("{name}.conflict-{tag}-{ts}"),
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn validate_segment(seg: &str) -> Result<(), ProtoError> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err(invalid(format!("非法路径段 {seg:?}")));
    }
    if seg.len() > MAX_SEGMENT_LEN {
        return Err(invalid("路径段过长"));
    }
    if seg.contains('/') || seg.contains('\\') || seg.contains('\0') {
        return Err(invalid("路径段包含非法字符"));
    }
    Ok(())
}

/// 远端绝对路径（相对于账户 root_path，`/` 为根）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RemotePath(String);

impl RemotePath {
    pub fn root() -> Self {
        Self("/".to_string())
    }

    pub fn new(raw: &str) -> Result<Self, ProtoError> {
        if raw.is_empty() || raw.len() > MAX_PATH_LEN {
            return Err(invalid("路径为空或过长"));
        }
        if raw.contains('\0') || raw.contains('\\') {
            return Err(invalid("包含非法字符"));
        }
        let mut segs = Vec::new();
        for seg in raw.split('/') {
            if seg.is_empty() {
                continue;
            }
            validate_segment(seg)?;
            segs.push(seg);
        }
        if segs.is_empty() {
            return Ok(Self::root());
        }
        Ok(Self(format!("/{}", segs.join("/"))))
    }

    pub fn from_rel(rel: &RelPath) -> Self {
        Self(format!("/{}", rel.as_str()))
    }

    /// 根路径返回 `None`。
    pub fn rel(&self) -> Option<RelPath> {
        if self.0 == "/" {
            None
        } else {
            RelPath::new(self.0.trim_start_matches('/')).ok()
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0 == "/"
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    pub fn file_name(&self) -> Option<&str> {
        self.segments().last()
    }

    pub fn parent(&self) -> Option<RemotePath> {
        if self.is_root() {
            return None;
        }
        let idx = self.0.rfind('/').unwrap_or(0);
        if idx == 0 {
            Some(RemotePath::root())
        } else {
            Some(RemotePath(format!("{}", &self.0[..idx])))
        }
    }

    pub fn join(&self, name: &str) -> Result<RemotePath, ProtoError> {
        validate_segment(name)?;
        let joined = if self.is_root() {
            format!("/{name}")
        } else {
            format!("{}/{}", self.0, name)
        };
        if joined.len() > MAX_PATH_LEN {
            return Err(invalid("路径过长"));
        }
        Ok(RemotePath(joined))
    }

    pub fn join_rel(&self, rel: &RelPath) -> RemotePath {
        if self.is_root() {
            RemotePath::from_rel(rel)
        } else {
            RemotePath(format!("{}/{}", self.0, rel.as_str()))
        }
    }

    /// 逐段百分号编码后的路径（以 `/` 开头），供 HTTP URL 拼接。
    pub fn encoded(&self) -> String {
        let parts: Vec<String> = self
            .segments()
            .map(|s| utf8_percent_encode(s, PATH_SEGMENT).to_string())
            .collect();
        format!("/{}", parts.join("/"))
    }

    /// 祖先目录列表（从根到自身，不含自身；用于逐级建目录）。
    pub fn ancestors_dirs(&self) -> Vec<RemotePath> {
        let mut out = Vec::new();
        let mut segs: Vec<&str> = self.segments().collect();
        segs.pop();
        let mut cur = RemotePath::root();
        out.push(cur.clone());
        for s in segs {
            cur = cur.join(s).expect("已校验的路径段");
            out.push(cur.clone());
        }
        out
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relpath_accepts_normal() {
        let p = RelPath::new("a/b/c.txt").unwrap();
        assert_eq!(p.file_name(), "c.txt");
        assert_eq!(p.parent().unwrap().as_str(), "a/b");
        assert_eq!(p.depth(), 3);
        assert_eq!(p.to_remote().as_str(), "/a/b/c.txt");
    }

    #[test]
    fn relpath_rejects_illegal() {
        for bad in [
            "", "/abs", "a/", "a//b", "../x", "a/../b", "a\\b", "./a", "a/./b",
        ] {
            assert!(RelPath::new(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn conflict_name_keeps_extension() {
        let p = RelPath::new("docs/report.v2.pdf").unwrap();
        let c = p.conflict_name("remote", "20261230T080000Z").unwrap();
        assert_eq!(
            c.as_str(),
            "docs/report.v2.conflict-remote-20261230T080000Z.pdf"
        );
        let p = RelPath::new("README").unwrap();
        assert_eq!(
            p.conflict_name("local", "T").unwrap().as_str(),
            "README.conflict-local-T"
        );
    }

    #[test]
    fn remote_path_normalizes() {
        assert_eq!(RemotePath::new("/").unwrap().as_str(), "/");
        assert_eq!(RemotePath::new("//a//b/").unwrap().as_str(), "/a/b");
        assert_eq!(RemotePath::new("a/b").unwrap().as_str(), "/a/b");
        assert!(RemotePath::new("/a/../b").is_err());
        let p = RemotePath::new("/a/b c/中文.txt").unwrap();
        assert_eq!(p.encoded(), "/a/b%20c/%E4%B8%AD%E6%96%87.txt");
        assert_eq!(p.parent().unwrap().as_str(), "/a/b c");
        assert_eq!(
            RemotePath::new("/a").unwrap().parent().unwrap().as_str(),
            "/"
        );
        assert!(RemotePath::root().parent().is_none());
    }

    #[test]
    fn ancestors_and_join() {
        let p = RemotePath::new("/a/b/c").unwrap();
        let dirs: Vec<String> = p.ancestors_dirs().iter().map(|d| d.to_string()).collect();
        assert_eq!(dirs, vec!["/", "/a", "/a/b"]);
        let rel = RelPath::new("x/y").unwrap();
        assert_eq!(RemotePath::root().join_rel(&rel).as_str(), "/x/y");
        assert_eq!(
            RemotePath::new("/r").unwrap().join_rel(&rel).as_str(),
            "/r/x/y"
        );
    }

    #[test]
    fn local_roundtrip() {
        let root = Path::new("/data/root");
        let rel = RelPath::new("a/b.txt").unwrap();
        let local = rel.to_local(root);
        assert_eq!(RelPath::from_local(root, &local).unwrap(), rel);
        assert!(RelPath::from_local(root, root).is_none());
    }
}
