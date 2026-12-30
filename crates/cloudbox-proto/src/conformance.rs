//! `RemoteFs` 共享契约测试：任意实现（Fake 与真实协议）都必须通过。
//!
//! 用法（集成测试或 `#[ignore]` 的 docker 测试）：
//! ```ignore
//! let fs = build_remote(...).await?;
//! cloudbox_proto::conformance::run_conformance(fs.as_ref(), "/cb-conformance").await;
//! ```

use bytes::Bytes;
use futures::StreamExt;

use crate::error::ProtoError;
use crate::model::{EntryKind, UploadResume};
use crate::paths::RemotePath;
use crate::traits::{ByteStream, RemoteFs};

fn p(s: &str) -> RemotePath {
    RemotePath::new(s).expect("契约测试路径合法")
}

async fn collect(mut stream: ByteStream) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(c) = stream.next().await {
        out.extend_from_slice(&c.expect("读取流错误"));
    }
    out
}

async fn read_all(fs: &dyn RemoteFs, path: &RemotePath) -> Vec<u8> {
    let stream = fs.read_range(path, 0, None).await.expect("read_range");
    collect(stream).await
}

async fn upload_small(fs: &dyn RemoteFs, tmp: &RemotePath, dest: &RemotePath, data: Vec<u8>) {
    let total = data.len() as u64;
    if fs.capabilities().upload_resume == UploadResume::Append {
        fs.write_chunk(tmp, 0, Bytes::from(data))
            .await
            .expect("write_chunk");
    } else {
        let stream: ByteStream =
            Box::pin(futures::stream::once(async move { Ok(Bytes::from(data)) }));
        fs.upload_stream(tmp, total, stream)
            .await
            .expect("upload_stream");
    }
    fs.finish_upload(tmp, dest, total)
        .await
        .expect("finish_upload");
}

/// 在 `base` 下运行全部契约检查；失败即 panic。
pub async fn run_conformance(fs: &dyn RemoteFs, base: &str) {
    let base = p(base);
    let tmp = base.join("cb.tmp").unwrap();
    let hello = base.join("hello.bin").unwrap();
    let moved_dir = base.join("sub").unwrap();
    let moved = moved_dir.join("hello2.bin").unwrap();
    let other = base.join("other.txt").unwrap();

    // 连接探测
    let info = fs.probe().await.expect("probe");
    assert!(info.root_exists, "根目录应存在");

    // 建目录与空列表
    fs.create_dir_all(&base).await.expect("create_dir_all");
    let listing = fs.list(&base).await.expect("list base");
    assert!(
        listing.iter().all(|m| m.path != hello && m.path != other),
        "初始目录应为空"
    );

    // 上传（含大于 256KiB 分块的追加写路径验证）
    let content: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    if fs.capabilities().upload_resume == UploadResume::Append {
        let chunk = 256 * 1024usize;
        let mut off = 0usize;
        while off < content.len() {
            let end = (off + chunk).min(content.len());
            fs.write_chunk(&tmp, off as u64, Bytes::copy_from_slice(&content[off..end]))
                .await
                .expect("write_chunk 分块");
            off = end;
        }
        fs.finish_upload(&tmp, &hello, content.len() as u64)
            .await
            .expect("finish_upload");
    } else {
        upload_small(fs, &tmp, &hello, content.clone()).await;
    }

    let meta = fs
        .stat(&hello)
        .await
        .expect("stat hello")
        .expect("hello 应存在");
    assert_eq!(meta.kind, EntryKind::File);
    assert_eq!(meta.size, content.len() as u64);
    assert_eq!(read_all(fs, &hello).await, content, "整文件读取应一致");

    // 分段读取 + 断点读取
    let mid = fs
        .read_range(&hello, 1000, Some(1500))
        .await
        .expect("read_range 片段");
    let mid = collect(mid).await;
    assert_eq!(mid, content[1000..2500]);
    let tail = fs
        .read_range(&hello, 299_000, None)
        .await
        .expect("read_range 尾部");
    let tail = collect(tail).await;
    assert_eq!(tail, content[299_000..]);

    // 列表
    let listing = fs.list(&base).await.expect("list base");
    assert!(
        listing.iter().any(|m| m.path == hello
            && m.kind == EntryKind::File
            && m.size == content.len() as u64),
        "列表应包含 hello.bin"
    );

    // 重命名到子目录
    fs.create_dir_all(&moved_dir).await.expect("create sub");
    fs.rename(&hello, &moved, true)
        .await
        .expect("rename 到子目录");
    assert!(
        fs.stat(&hello).await.expect("stat old").is_none(),
        "旧路径应消失"
    );
    assert!(
        fs.stat(&moved).await.expect("stat moved").is_some(),
        "新路径应存在"
    );

    // overwrite=false 时已存在目标必须报 AlreadyExists
    fs.write_chunk(&tmp, 0, Bytes::from_static(b"x")).await.ok();
    upload_small(fs, &base.join("t2.tmp").unwrap(), &other, b"other".to_vec()).await;
    let err = fs
        .rename(&other, &moved, false)
        .await
        .expect_err("overwrite=false 目标存在应失败");
    assert!(
        matches!(err, ProtoError::AlreadyExists(_)),
        "期望 AlreadyExists，实际 {err:?}"
    );
    // overwrite=true 覆盖
    fs.rename(&other, &moved, true)
        .await
        .expect("overwrite 重命名");
    assert_eq!(read_all(fs, &moved).await, b"other");

    // 不存在的文件
    let err = fs.stat(&base.join("nope.bin").unwrap()).await;
    assert!(matches!(err, Ok(None)), "不存在应返回 Ok(None)");
    let err = fs
        .read_range(&base.join("nope.bin").unwrap(), 0, None)
        .await;
    assert!(
        matches!(err, Err(ProtoError::NotFound(_))),
        "读取不存在应为 NotFound"
    );

    // 删除文件
    fs.delete_file(&moved).await.expect("delete_file");
    assert!(fs.stat(&moved).await.expect("stat deleted").is_none());
    let err = fs.delete_file(&moved).await.expect_err("重复删除应失败");
    assert!(
        matches!(err, ProtoError::NotFound(_)),
        "重复删除期望 NotFound: {err:?}"
    );

    // 删除非空目录失败，清空后成功
    let nested = base.join("nested").unwrap();
    let nested_child = nested.join("child.txt").unwrap();
    fs.create_dir_all(&nested).await.expect("create nested");
    upload_small(
        fs,
        &base.join("t3.tmp").unwrap(),
        &nested_child,
        b"c".to_vec(),
    )
    .await;
    let err = fs
        .delete_dir(&nested)
        .await
        .expect_err("非空目录删除应失败");
    assert!(
        !matches!(err, ProtoError::NotFound(_)),
        "非空目录应为协议类错误: {err:?}"
    );
    fs.delete_file(&nested_child).await.expect("删除子文件");
    fs.delete_dir(&nested).await.expect("删除空目录");
    assert!(fs.stat(&nested).await.expect("stat nested").is_none());

    // 清理基础目录
    let _ = fs.delete_file(&moved).await;
    let listing = fs.list(&base).await.expect("list base 清理前");
    for m in listing {
        if m.kind == EntryKind::File {
            let _ = fs.delete_file(&m.path).await;
        }
    }
    let _ = fs.delete_dir(&moved_dir).await;
    let _ = fs.delete_dir(&base).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeRemoteFs;
    use crate::model::Capabilities;

    #[tokio::test]
    async fn fake_passes_conformance_append() {
        let fs = FakeRemoteFs::new();
        run_conformance(&fs, "/cb-conformance").await;
    }

    #[tokio::test]
    async fn fake_passes_conformance_streaming() {
        let caps = Capabilities {
            upload_resume: UploadResume::None,
            ..Capabilities::default()
        };
        let fs = FakeRemoteFs::with_capabilities(caps);
        run_conformance(&fs, "/cb-conformance").await;
    }

    #[tokio::test]
    async fn fake_streaming_rejects_truncated_upload() {
        let caps = Capabilities {
            upload_resume: UploadResume::None,
            ..Capabilities::default()
        };
        let fs = FakeRemoteFs::with_capabilities(caps);
        let tmp = p("/tmp.part");
        let stream: ByteStream = Box::pin(futures::stream::once(async {
            Ok(Bytes::from_static(b"abc"))
        }));
        let err = fs
            .upload_stream(&tmp, 10, stream)
            .await
            .expect_err("截断上传应失败");
        assert!(err.is_retryable());
    }

    #[tokio::test]
    async fn fake_idempotent_rewrite_same_offset() {
        let fs = FakeRemoteFs::new();
        fs.create_dir_all(&p("/d")).await.unwrap();
        let f = p("/d/a.bin");
        fs.write_chunk(&f, 0, Bytes::from_static(b"hello"))
            .await
            .unwrap();
        fs.write_chunk(&f, 0, Bytes::from_static(b"hello"))
            .await
            .unwrap();
        fs.write_chunk(&f, 5, Bytes::from_static(b" world"))
            .await
            .unwrap();
        assert_eq!(fs.read("/d/a.bin").unwrap(), b"hello world");
    }
}
