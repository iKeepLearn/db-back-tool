use super::CosItem;
use crate::config::TencentCosConfig;
use crate::error::{Error, Result};
use crate::storage::{Storage, object_key};
use chrono::{DateTime, Utc};
use cos_rust_sdk::{BucketClient, Config, CosClient, ListObjectsV2Options, ObjectClient};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::info;

/// SDK 用单次 PUT 上传，超时覆盖整个文件的传输时间，所以要给足。
/// 这是换 object_store 分片上传之前的临时办法。
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TencentCosItem {
    #[serde(rename = "Key")]
    pub key: String,
    #[serde(rename = "LastModified")]
    pub last_modified: DateTime<Utc>,
    #[serde(rename = "Size")]
    pub size: u64,
}

impl From<TencentCosItem> for CosItem {
    fn from(item: TencentCosItem) -> Self {
        CosItem {
            key: item.key,
            last_modified: item.last_modified,
            size: item.size,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TencentCos {
    pub client: CosClient,
}

#[async_trait::async_trait]
impl Storage for TencentCos {
    async fn upload(&self, file_path: &Path, cos_path: &str) -> Result<()> {
        let file_name = file_path.file_name().unwrap().to_string_lossy();
        let cos_path_full = object_key(cos_path, &file_name);
        let object_client = ObjectClient::new(self.client.clone());

        object_client
            .put_object_from_file(&cos_path_full, &PathBuf::from(file_path), None)
            .await
            .map_err(|e| Error::StorageUpload {
                path: file_path.to_path_buf(),
                message: e.to_string(),
            })?;

        info!("Successfully uploaded: {}", file_name);
        Ok(())
    }

    async fn list(&self, key: &str) -> Result<Vec<CosItem>> {
        let bucket_client = BucketClient::new(self.client.clone());
        let mut contents = Vec::new();
        let mut continuation_token = None;

        // 单次最多返回 1000 个对象，要翻页直到 is_truncated 为 false
        loop {
            let list_options = ListObjectsV2Options {
                prefix: Some(key.to_string()),
                continuation_token: continuation_token.clone(),
                ..Default::default()
            };
            let response = bucket_client
                .list_objects_v2(Some(list_options))
                .await
                .map_err(|e| Error::StorageList(e.to_string()))?;
            contents.extend(response.contents);

            if !response.is_truncated {
                break;
            }
            let next = response.next_continuation_token;
            // 防御：服务端没给新的 token 时报错，避免死循环或拿着残缺列表继续
            if next.is_empty() || continuation_token.as_ref() == Some(&next) {
                return Err(Error::StorageList("分页 token 无效".to_string()));
            }
            continuation_token = Some(next);
        }

        let result = contents
            .into_iter()
            .map(|item| {
                match DateTime::parse_from_rfc3339(&item.last_modified)
                    .map(|dt| dt.with_timezone(&Utc))
                {
                    Ok(last_modified) => CosItem {
                        key: item.key,
                        last_modified,
                        size: item.size,
                    },
                    Err(e) => {
                        info!(
                            "Failed to parse last_modified: {} ({})",
                            item.last_modified, e
                        );
                        CosItem {
                            key: item.key,
                            last_modified: Utc::now(),
                            size: item.size,
                        }
                    }
                }
            })
            .collect();
        Ok(result)
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let object_client = ObjectClient::new(self.client.clone());
        object_client
            .delete_object(key)
            .await
            .map_err(|e| Error::StorageDelete {
                key: key.to_string(),
                message: e.to_string(),
            })?;

        info!("Successfully deleted: {}", key);
        Ok(())
    }
}

impl TencentCos {
    pub fn new(config: &TencentCosConfig) -> Self {
        // 创建配置
        let config = Config::new(
            &config.secret_id,
            &config.secret_key,
            &config.region,
            &config.bucket,
        )
        .with_timeout(UPLOAD_TIMEOUT)
        .with_https(true);

        // 创建客户端
        let client = CosClient::new(config).expect("init cos client failed");
        TencentCos { client }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn page(key: &str, truncated: bool, next: &str) -> String {
        format!(
            "<ListBucketResult><Name>b</Name><KeyCount>1</KeyCount><MaxKeys>1</MaxKeys>\
             <IsTruncated>{truncated}</IsTruncated>\
             <NextContinuationToken>{next}</NextContinuationToken>\
             <Contents><Key>{key}</Key><LastModified>2020-01-01T00:00:00Z</LastModified>\
             <ETag>e</ETag><Size>1</Size><StorageClass>STANDARD</StorageClass></Contents>\
             </ListBucketResult>"
        )
    }

    #[tokio::test]
    async fn test_list_follows_pagination() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for body in [page("db/a", true, "t2"), page("db/b", false, "")] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                requests.push(String::from_utf8_lossy(&buf[..n]).to_string());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });

        let config = Config::new("id", "key", "ap-test", "b")
            .with_domain(addr.to_string())
            .with_https(false);
        let cos = TencentCos {
            client: CosClient::new(config).unwrap(),
        };

        let keys: Vec<_> = cos
            .list("db/")
            .await
            .unwrap()
            .into_iter()
            .map(|i| i.key)
            .collect();

        assert_eq!(keys, ["db/a", "db/b"]);
        assert!(server.await.unwrap()[1].contains("continuation-token=t2"));
    }
}
