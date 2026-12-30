//! 内存中的 `FakeRemoteFs`：核心集成测试与契约测试使用，不依赖网络与真实时钟。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;

use crate::error::{ProtoError, ProtoResult};
use crate::model::{Capabilities, EntryKind, RemoteInfo, RemoteMeta};
use crate::paths::RemotePath;
use crate::traits::{ByteStream, RemoteFs};

#[derive(Debug, Clone)]
enum Node {
    Dir { mtime_ms: i64 },
    File { data: Vec<u8>, mtime_ms: i64 },
}

#[derive(Debug)]
struct FakeState {
    nodes: BTreeMap<String, Node>,
    server_name: String,
    clock_ms: i64,
    fail_next_writes: usize,
    fail_next_reads: usize,
}

/// 内存远端文件系统。所有路径均以规范化绝对路径为键（根为 `/`）。
#[derive(Clone)]
pub struct FakeRemoteFs {
    state: Arc<Mutex<FakeState>>,
    caps: Capabilities,
}

fn key(path: &RemotePath) -> String {
    path.as_str().to_string()
}

fn parent_key(key: &str) -> Option<String> {
    if key == "/" {
        return None;
    }
    match key.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(i) => Some(key[..i].to_string()),
        None => None,
    }
}

fn path_from_key(k: &str) -> RemotePath {
    RemotePath::new(k).expect("fake 内部路径合法")
}

impl Default for FakeRemoteFs {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRemoteFs {
    pub fn new() -> Self {
        Self::with_capabilities(Capabilities::default())
    }

    pub fn with_capabilities(caps: Capabilities) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "/".to_string(),
            Node::Dir {
                mtime_ms: 1_700_000_000_000,
            },
        );
        Self {
            state: Arc::new(Mutex::new(FakeState {
                nodes,
                server_name: "fake".to_string(),
                clock_ms: 1_700_000_000_000,
                fail_next_writes: 0,
                fail_next_reads: 0,
            })),
            caps,
        }
    }

    pub fn set_clock(&self, now_ms: i64) {
        self.state.lock().unwrap().clock_ms = now_ms;
    }

    pub fn fail_next_writes(&self, n: usize) {
        self.state.lock().unwrap().fail_next_writes = n;
    }

    pub fn fail_next_reads(&self, n: usize) {
        self.state.lock().unwrap().fail_next_reads = n;
    }

    pub fn seed_dir(&self, path: &str) {
        let p = RemotePath::new(path).expect("测试路径");
        let mut st = self.state.lock().unwrap();
        let clock = st.clock_ms;
        for dir in p
            .ancestors_dirs()
            .into_iter()
            .chain(std::iter::once(p.clone()))
        {
            st.nodes
                .entry(key(&dir))
                .or_insert(Node::Dir { mtime_ms: clock });
        }
    }

    pub fn seed_file(&self, path: &str, data: &[u8], mtime_ms: i64) {
        let p = RemotePath::new(path).expect("测试路径");
        let mut st = self.state.lock().unwrap();
        if let Some(parent) = p.parent() {
            for dir in parent
                .ancestors_dirs()
                .into_iter()
                .chain(std::iter::once(parent.clone()))
            {
                st.nodes.entry(key(&dir)).or_insert(Node::Dir { mtime_ms });
            }
        }
        st.nodes.insert(
            key(&p),
            Node::File {
                data: data.to_vec(),
                mtime_ms,
            },
        );
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let p = RemotePath::new(path).ok()?;
        let st = self.state.lock().unwrap();
        match st.nodes.get(&key(&p)) {
            Some(Node::File { data, .. }) => Some(data.clone()),
            _ => None,
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        let Ok(p) = RemotePath::new(path) else {
            return false;
        };
        self.state.lock().unwrap().nodes.contains_key(&key(&p))
    }

    pub fn is_dir(&self, path: &str) -> bool {
        let Ok(p) = RemotePath::new(path) else {
            return false;
        };
        matches!(
            self.state.lock().unwrap().nodes.get(&key(&p)),
            Some(Node::Dir { .. })
        )
    }

    /// 所有文件的路径（排序，含回收站等全部节点）。
    pub fn file_paths(&self) -> Vec<String> {
        let st = self.state.lock().unwrap();
        st.nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::File { .. }))
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn dir_paths(&self) -> Vec<String> {
        let st = self.state.lock().unwrap();
        st.nodes
            .iter()
            .filter(|(_, n)| matches!(n, Node::Dir { .. }))
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn next_mtime(st: &FakeState) -> i64 {
        st.clock_ms
    }
}

#[async_trait]
impl RemoteFs for FakeRemoteFs {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn probe(&self) -> ProtoResult<RemoteInfo> {
        let st = self.state.lock().unwrap();
        Ok(RemoteInfo {
            server: st.server_name.clone(),
            root_exists: st.nodes.contains_key("/"),
            capabilities: self.caps.clone(),
        })
    }

    async fn stat(&self, path: &RemotePath) -> ProtoResult<Option<RemoteMeta>> {
        let st = self.state.lock().unwrap();
        Ok(st.nodes.get(&key(path)).map(|n| match n {
            Node::Dir { mtime_ms } => RemoteMeta {
                path: path.clone(),
                kind: EntryKind::Dir,
                size: 0,
                mtime_ms: *mtime_ms,
                etag: None,
            },
            Node::File { data, mtime_ms } => RemoteMeta {
                path: path.clone(),
                kind: EntryKind::File,
                size: data.len() as u64,
                mtime_ms: *mtime_ms,
                etag: None,
            },
        }))
    }

    async fn list(&self, path: &RemotePath) -> ProtoResult<Vec<RemoteMeta>> {
        let st = self.state.lock().unwrap();
        match st.nodes.get(&key(path)) {
            Some(Node::Dir { .. }) => {}
            Some(Node::File { .. }) => return Err(ProtoError::NotADirectory(path.to_string())),
            None => return Err(ProtoError::NotFound(path.to_string())),
        }
        let k = key(path);
        let mut out = Vec::new();
        for (nk, node) in &st.nodes {
            if nk == &k || parent_key(nk).as_deref() != Some(k.as_str()) {
                continue;
            }
            let p = path_from_key(nk);
            match node {
                Node::Dir { mtime_ms } => out.push(RemoteMeta {
                    path: p,
                    kind: EntryKind::Dir,
                    size: 0,
                    mtime_ms: *mtime_ms,
                    etag: None,
                }),
                Node::File { data, mtime_ms } => out.push(RemoteMeta {
                    path: p,
                    kind: EntryKind::File,
                    size: data.len() as u64,
                    mtime_ms: *mtime_ms,
                    etag: None,
                }),
            }
        }
        Ok(out)
    }

    async fn create_dir_all(&self, path: &RemotePath) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        let clock = FakeState::clock_ms_of(&st);
        for dir in path
            .ancestors_dirs()
            .into_iter()
            .chain(std::iter::once(path.clone()))
        {
            let k = key(&dir);
            match st.nodes.get(&k) {
                Some(Node::Dir { .. }) => {}
                Some(Node::File { .. }) => return Err(ProtoError::AlreadyExists(dir.to_string())),
                None => {
                    st.nodes.insert(k, Node::Dir { mtime_ms: clock });
                }
            }
        }
        Ok(())
    }

    async fn read_range(
        &self,
        path: &RemotePath,
        offset: u64,
        len: Option<u64>,
    ) -> ProtoResult<ByteStream> {
        let mut st = self.state.lock().unwrap();
        if st.fail_next_reads > 0 {
            st.fail_next_reads -= 1;
            return Err(ProtoError::Transient("注入的读取失败".to_string()));
        }
        let data = match st.nodes.get(&key(path)) {
            Some(Node::File { data, .. }) => data.clone(),
            Some(Node::Dir { .. }) => return Err(ProtoError::IsADirectory(path.to_string())),
            None => return Err(ProtoError::NotFound(path.to_string())),
        };
        let start = offset as usize;
        if start > data.len() {
            return Err(ProtoError::Protocol(format!(
                "读取偏移 {offset} 超过文件大小 {}",
                data.len()
            )));
        }
        let end = match len {
            Some(l) => data.len().min(start.saturating_add(l as usize)),
            None => data.len(),
        };
        let slice = Bytes::copy_from_slice(&data[start..end]);
        let stream = futures::stream::once(async move { Ok(slice) });
        Ok(Box::pin(stream))
    }

    async fn write_chunk(&self, path: &RemotePath, offset: u64, data: Bytes) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        if st.fail_next_writes > 0 {
            st.fail_next_writes -= 1;
            return Err(ProtoError::Transient("注入的写入失败".to_string()));
        }
        let clock = FakeState::clock_ms_of(&st);
        let k = key(path);
        if let Some(parent) = path.parent() {
            let pk = key(&parent);
            match st.nodes.get(&pk) {
                Some(Node::Dir { .. }) => {}
                Some(Node::File { .. }) => {
                    return Err(ProtoError::NotADirectory(parent.to_string()))
                }
                None => return Err(ProtoError::NotFound(parent.to_string())),
            }
        }
        let existing_is_dir = matches!(st.nodes.get(&k), Some(Node::Dir { .. }));
        if existing_is_dir {
            return Err(ProtoError::IsADirectory(path.to_string()));
        }
        let off = offset as usize;
        match st.nodes.get_mut(&k) {
            Some(Node::File { data: existing, .. }) => {
                if off > existing.len() {
                    return Err(ProtoError::Protocol(format!(
                        "写入偏移 {offset} 超过已有长度 {}",
                        existing.len()
                    )));
                }
                let end = off + data.len();
                if end > existing.len() {
                    existing.resize(end, 0);
                }
                existing[off..end].copy_from_slice(&data);
                if let Some(Node::File { mtime_ms, .. }) = st.nodes.get_mut(&k) {
                    *mtime_ms = clock;
                }
            }
            _ => {
                if offset != 0 {
                    return Err(ProtoError::Protocol("新文件必须从偏移 0 开始写入".into()));
                }
                st.nodes.insert(
                    k,
                    Node::File {
                        data: data.to_vec(),
                        mtime_ms: clock,
                    },
                );
            }
        }
        Ok(())
    }

    async fn upload_stream(
        &self,
        path: &RemotePath,
        total_size: u64,
        mut body: ByteStream,
    ) -> ProtoResult<()> {
        use futures::StreamExt;
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            buf.extend_from_slice(&chunk);
        }
        if buf.len() as u64 != total_size {
            return Err(ProtoError::Transient(format!(
                "上传流不完整: 期望 {total_size} 实得 {}",
                buf.len()
            )));
        }
        self.write_chunk(path, 0, Bytes::from(buf)).await
    }

    async fn finish_upload(
        &self,
        tmp: &RemotePath,
        dest: &RemotePath,
        total_size: u64,
    ) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        let tk = key(tmp);
        let node = match st.nodes.get(&tk) {
            Some(Node::File { data, .. }) => {
                if data.len() as u64 != total_size {
                    return Err(ProtoError::Protocol(format!(
                        "临时文件大小 {} 与期望 {total_size} 不一致",
                        data.len()
                    )));
                }
                st.nodes.remove(&tk).expect("刚检查存在")
            }
            Some(Node::Dir { .. }) => return Err(ProtoError::IsADirectory(tmp.to_string())),
            None => return Err(ProtoError::NotFound(tmp.to_string())),
        };
        let dk = key(dest);
        if let Some(parent) = dest.parent() {
            let pk = key(&parent);
            if !matches!(st.nodes.get(&pk), Some(Node::Dir { .. })) {
                return Err(ProtoError::NotFound(parent.to_string()));
            }
        }
        if tk != dk {
            st.nodes.remove(&dk);
        }
        st.nodes.insert(dk, node);
        Ok(())
    }

    async fn rename(&self, from: &RemotePath, to: &RemotePath, overwrite: bool) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        let fk = key(from);
        let tkk = key(to);
        if !st.nodes.contains_key(&fk) {
            return Err(ProtoError::NotFound(from.to_string()));
        }
        if from.is_root() || to.is_root() {
            return Err(ProtoError::Protocol("不能重命名根目录".into()));
        }
        if tkk.starts_with(&format!("{fk}/")) {
            return Err(ProtoError::Protocol("不能把目录移动到自身内部".into()));
        }
        if !overwrite && st.nodes.contains_key(&tkk) {
            return Err(ProtoError::AlreadyExists(to.to_string()));
        }
        if let Some(parent) = to.parent() {
            let pk = key(&parent);
            if !matches!(st.nodes.get(&pk), Some(Node::Dir { .. })) {
                return Err(ProtoError::NotFound(parent.to_string()));
            }
        }
        // 目标存在时先删除（模拟覆盖语义）
        if st.nodes.contains_key(&tkk) {
            let prefix = format!("{tkk}/");
            st.nodes.retain(|k, _| k != &tkk && !k.starts_with(&prefix));
        }
        let moved: Vec<(String, Node)> = st
            .nodes
            .iter()
            .filter(|(k, _)| *k == &fk || k.starts_with(&format!("{fk}/")))
            .map(|(k, n)| (k.clone(), n.clone()))
            .collect();
        for (k, _) in &moved {
            st.nodes.remove(k);
        }
        for (k, n) in moved {
            let new_key = if k == fk {
                tkk.clone()
            } else {
                format!("{tkk}{}", &k[fk.len()..])
            };
            st.nodes.insert(new_key, n);
        }
        Ok(())
    }

    async fn delete_file(&self, path: &RemotePath) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        match st.nodes.get(&key(path)) {
            Some(Node::File { .. }) => {
                st.nodes.remove(&key(path));
                Ok(())
            }
            Some(Node::Dir { .. }) => Err(ProtoError::IsADirectory(path.to_string())),
            None => Err(ProtoError::NotFound(path.to_string())),
        }
    }

    async fn delete_dir(&self, path: &RemotePath) -> ProtoResult<()> {
        let mut st = self.state.lock().unwrap();
        let k = key(path);
        if path.is_root() {
            return Err(ProtoError::Protocol("不能删除根目录".into()));
        }
        match st.nodes.get(&k) {
            Some(Node::Dir { .. }) => {}
            Some(Node::File { .. }) => return Err(ProtoError::NotADirectory(path.to_string())),
            None => return Err(ProtoError::NotFound(path.to_string())),
        }
        let prefix = format!("{k}/");
        if st.nodes.keys().any(|n| n.starts_with(&prefix)) {
            return Err(ProtoError::Protocol(format!("目录非空: {path}")));
        }
        st.nodes.remove(&k);
        Ok(())
    }
}

impl FakeState {
    fn clock_ms_of(st: &FakeState) -> i64 {
        st.clock_ms
    }
}
