//! Tencent COS, Aliyun OSS, and other S3-compatible storage, all using `object_store`.

use super::{CosItem, Storage, object_key};
use crate::config::{AliyunOssConfig, S3OssConfig, TencentCosConfig};
use crate::error::{Error, Result};
use futures::{StreamExt, TryStreamExt};
use object_store::aws::{AmazonS3, AmazonS3Builder};
use object_store::buffered::BufWriter;
use object_store::path::Path as ObjectPath;
use object_store::{ClientOptions, ObjectStore, ObjectStoreExt};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tracing::{error, info};

/// Timeout for a single request. Large files use multipart upload, so this is per part.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Number of concurrent upload parts. Kept low to avoid saturating the server's upload bandwidth.
const UPLOAD_CONCURRENCY: usize = 2;

pub struct ObjectStorage {
    store: Arc<dyn ObjectStore>,
}

/// Virtual-hosted style requires the endpoint to include the bucket name.
/// Default to https when no scheme is given.
fn virtual_hosted_endpoint(endpoint: &str, bucket: &str) -> String {
    let (scheme, host) = endpoint.split_once("://").unwrap_or(("https", endpoint));
    let host = host.trim_end_matches('/');
    if host.starts_with(&format!("{bucket}.")) {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{bucket}.{host}")
    }
}

/// `oss-cn-shanghai.aliyuncs.com` -> `cn-shanghai`, used for request signing.
fn aliyun_region(endpoint: &str) -> &str {
    let host = endpoint.split_once("://").map_or(endpoint, |(_, h)| h);
    let label = host.split('.').next().unwrap_or(host);
    label
        .trim_start_matches("oss-")
        .trim_end_matches("-internal")
}

fn builder(bucket: &str, id: &str, key: &str) -> AmazonS3Builder {
    AmazonS3Builder::new()
        .with_bucket_name(bucket)
        .with_access_key_id(id)
        .with_secret_access_key(key)
        .with_client_options(ClientOptions::new().with_timeout(REQUEST_TIMEOUT))
}

/// Third-party compatible services may not support bulk delete; delete one by one.
fn compatible(builder: AmazonS3Builder, endpoint: String) -> AmazonS3Builder {
    builder
        .with_allow_http(endpoint.starts_with("http://"))
        .with_endpoint(endpoint)
        .with_disable_bulk_delete(true)
}

impl ObjectStorage {
    fn build(builder: AmazonS3Builder) -> Result<Self> {
        let store: AmazonS3 = builder.build().map_err(|e| {
            Error::InvalidConfig(format!("Invalid object storage configuration: {e}"))
        })?;
        Ok(Self {
            store: Arc::new(store),
        })
    }

    pub fn tencent(c: &TencentCosConfig) -> Result<Self> {
        let endpoint = format!("https://{}.cos.{}.myqcloud.com", c.bucket, c.region);
        let base = builder(&c.bucket, &c.secret_id, &c.secret_key)
            .with_region(&c.region)
            .with_virtual_hosted_style_request(true);
        Self::build(compatible(base, endpoint))
    }

    pub fn aliyun(c: &AliyunOssConfig) -> Result<Self> {
        let base = builder(&c.bucket, &c.secret_id, &c.secret_key)
            .with_region(aliyun_region(&c.end_point))
            .with_virtual_hosted_style_request(true);
        let endpoint = virtual_hosted_endpoint(&c.end_point, &c.bucket);
        Self::build(compatible(base, endpoint))
    }

    pub fn s3(c: &S3OssConfig) -> Result<Self> {
        // The sample config uses null or an empty string to mean "not set"
        let set = |v: &Option<String>| v.clone().filter(|s| !s.is_empty() && s != "null");
        let mut base = builder(&c.bucket, &c.secret_id, &c.secret_key)
            .with_virtual_hosted_style_request(!c.path_style);
        if let Some(region) = set(&c.region) {
            base = base.with_region(region);
        }
        if let Some(endpoint) = set(&c.end_point) {
            let endpoint = if c.path_style {
                match endpoint.contains("://") {
                    true => endpoint,
                    false => format!("https://{endpoint}"),
                }
            } else {
                virtual_hosted_endpoint(&endpoint, &c.bucket)
            };
            base = compatible(base, endpoint);
        }
        Self::build(base)
    }
}

/// Use `parse` instead of `from`: the latter percent-encodes non-ASCII database names.
fn parse_key(key: &str) -> Result<ObjectPath> {
    ObjectPath::parse(key).map_err(|e| Error::Storage(format!("Invalid object name {key}: {e}")))
}

#[async_trait::async_trait]
impl Storage for ObjectStorage {
    async fn upload(&self, file_path: &Path, cos_path: &str) -> Result<()> {
        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::FileNotFound(file_path.to_path_buf()))?;
        let key = parse_key(&object_key(cos_path, file_name))?;
        let upload_error = |message: String| Error::StorageUpload {
            path: file_path.to_path_buf(),
            message,
        };

        let file_size = tokio::fs::metadata(file_path).await?.len();
        let started = Instant::now();
        info!(
            "Object storage upload started: key={}, source={}, size={} bytes",
            key,
            file_path.display(),
            file_size
        );

        let mut source = tokio::fs::File::open(file_path).await.map_err(|e| {
            error!("Failed to open {} for upload: {}", file_path.display(), e);
            e
        })?;
        // Small files use a single PUT; exceeding the buffer switches to multipart upload
        let mut target = BufWriter::new(self.store.clone(), key.clone())
            .with_max_concurrency(UPLOAD_CONCURRENCY);
        if let Err(e) = tokio::io::copy(&mut source, &mut target).await {
            error!("Object storage upload failed: key={}, error={}", key, e);
            // Best-effort cleanup of leftover parts; return the original error first
            let _ = target.abort().await;
            return Err(upload_error(e.to_string()));
        }
        // The object is committed only after a successful shutdown
        target.shutdown().await.map_err(|e| {
            error!("Object storage upload failed: key={}, error={}", key, e);
            upload_error(e.to_string())
        })?;

        info!(
            "Object storage upload completed: key={}, size={} bytes, {:.2}s",
            key,
            file_size,
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    async fn download(&self, key: &str, dest: &Path) -> Result<()> {
        let object_path = parse_key(key)?;
        let storage_error = |e: object_store::Error| Error::Storage(format!("Download {key}: {e}"));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(dest).await?;

        let result: Result<()> = async {
            let mut stream = self
                .store
                .get(&object_path)
                .await
                .map_err(storage_error)?
                .into_stream();
            while let Some(chunk) = stream.next().await {
                file.write_all(&chunk.map_err(storage_error)?).await?;
            }
            file.flush().await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }

    async fn list(&self, prefix: &str) -> Result<Vec<CosItem>> {
        // Prefix matches at path-segment boundaries; object_store handles pagination
        let prefix = parse_key(prefix.trim_matches('/'))?;
        self.store
            .list(Some(&prefix))
            .map_ok(|m| CosItem {
                key: m.location.to_string(),
                last_modified: m.last_modified,
                size: m.size,
            })
            .try_collect()
            .await
            .map_err(|e| Error::StorageList(e.to_string()))
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.store
            .delete(&parse_key(key)?)
            .await
            .map_err(|e| Error::StorageDelete {
                key: key.to_string(),
                message: e.to_string(),
            })?;
        info!("Successfully deleted: {}", key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;

    #[test]
    fn test_endpoints() {
        let expected = "https://b.oss-cn-shanghai.aliyuncs.com";
        for input in [
            "oss-cn-shanghai.aliyuncs.com",
            "https://oss-cn-shanghai.aliyuncs.com/",
            "b.oss-cn-shanghai.aliyuncs.com",
        ] {
            assert_eq!(virtual_hosted_endpoint(input, "b"), expected);
        }
        assert_eq!(
            aliyun_region("oss-cn-shanghai-internal.aliyuncs.com"),
            "cn-shanghai"
        );
    }

    /// Cover the multipart upload path and non-ASCII object names.
    #[tokio::test]
    async fn test_large_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("订单库_20200101_000000.7z");
        let data: Vec<u8> = (0..25 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&source, &data).unwrap();
        let storage = ObjectStorage {
            store: Arc::new(InMemory::new()),
        };

        storage.upload(&source, "db").await.unwrap();

        let items = storage.list("db/").await.unwrap();
        assert_eq!(items[0].key, "db/订单库_20200101_000000.7z");
        assert_eq!(items[0].size, data.len() as u64);
        let copy = dir.path().join("copy");
        storage.download(&items[0].key, &copy).await.unwrap();
        assert!(std::fs::read(&copy).unwrap() == data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
