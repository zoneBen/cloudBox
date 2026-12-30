//! `RemoteFs` 抽象：核心只通过该 trait 访问远端存储。

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;

use crate::error::{ProtoError, ProtoResult};
use crate::model::{Capabilities, RemoteInfo, RemoteMeta};
use crate::paths::RemotePath;

pub type ByteStream = BoxStream<'static, ProtoResult<Bytes>>;

#[async_trait]
pub trait RemoteFs: Send + Sync {
    fn capabilities(&self) -> &Capabilities;

    /// 测试连接并返回服务端信息。
    async fn probe(&self) -> ProtoResult<RemoteInfo>;

    async fn stat(&self, path: &RemotePath) -> ProtoResult<Option<RemoteMeta>>;

    /// 非递归列出目录直接子项（不含自身）。
    async fn list(&self, path: &RemotePath) -> ProtoResult<Vec<RemoteMeta>>;

    async fn create_dir_all(&self, path: &RemotePath) -> ProtoResult<()>;

    /// 读取 `[offset, offset+len)`（`len=None` 表示到文件末尾）。不支持续传的实现忽略 offset=0 之外的偏移。
    async fn read_range(
        &self,
        path: &RemotePath,
        offset: u64,
        len: Option<u64>,
    ) -> ProtoResult<ByteStream>;

    /// 按偏移写入临时文件（可续传协议使用）。`offset` 必须等于当前文件长度或更小（幂等覆盖）。
    async fn write_chunk(&self, path: &RemotePath, offset: u64, data: Bytes) -> ProtoResult<()>;

    /// 流式整文件上传（不可续传协议使用，WebDAV PUT）。若流提前结束且字节数不足 `total_size`，应返回错误。
    async fn upload_stream(
        &self,
        path: &RemotePath,
        total_size: u64,
        body: ByteStream,
    ) -> ProtoResult<()>;

    /// 把临时文件原子重命名到目标路径（覆盖）。
    async fn finish_upload(
        &self,
        tmp: &RemotePath,
        dest: &RemotePath,
        total_size: u64,
    ) -> ProtoResult<()>;

    /// 服务器端重命名/移动（不消耗数据流量）。
    async fn rename(&self, from: &RemotePath, to: &RemotePath, overwrite: bool) -> ProtoResult<()>;

    async fn delete_file(&self, path: &RemotePath) -> ProtoResult<()>;

    /// 仅删除空目录。
    async fn delete_dir(&self, path: &RemotePath) -> ProtoResult<()>;
}

/// 向远端写入一个小文件：写临时路径后原子改名（用于回收站元数据等）。
pub async fn write_small_file(
    remote: &dyn RemoteFs,
    tmp: &RemotePath,
    dest: &RemotePath,
    data: Bytes,
) -> ProtoResult<()> {
    let total = data.len() as u64;
    if remote.capabilities().upload_resume == crate::model::UploadResume::Append {
        remote.write_chunk(tmp, 0, data).await?;
    } else {
        let stream: ByteStream = Box::pin(futures::stream::once(async move { Ok(data) }));
        remote.upload_stream(tmp, total, stream).await?;
    }
    remote.finish_upload(tmp, dest, total).await
}

/// 把协议错误转换为核心错误码（`ProtoError` 已带 `code()`）。
pub fn is_retryable(err: &ProtoError) -> bool {
    err.is_retryable()
}
