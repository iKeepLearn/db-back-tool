use crate::error::Result;
use chrono::{DateTime, Utc};
use humansize::{DECIMAL, format_size};
use serde::{Deserialize, Serialize};
use std::borrow::Cow::{self, Borrowed};
use std::cmp::Ordering;
use std::path::Path;
use tabled::Tabled;

pub mod local_storage;
pub mod object;

/// Join object keys so the result is the same whether `cos_path` ends with `/` or not.
pub fn object_key(cos_path: &str, file_name: &str) -> String {
    let prefix = cos_path.trim_end_matches('/');
    if prefix.is_empty() {
        file_name.to_string()
    } else {
        format!("{prefix}/{file_name}")
    }
}

#[async_trait::async_trait]
pub trait Storage: Send + Sync {
    async fn upload(&self, file_path: &Path, cos_path: &str) -> Result<()>;
    async fn download(&self, key: &str, dest: &Path) -> Result<()>;
    async fn list(&self, key: &str) -> Result<Vec<CosItem>>;
    async fn delete(&self, backup_name: &str) -> Result<()>;
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CosItem {
    pub key: String,
    pub last_modified: DateTime<Utc>,
    pub size: u64,
}

impl PartialEq for CosItem {
    fn eq(&self, other: &Self) -> bool {
        self.last_modified == other.last_modified
    }
}

impl Eq for CosItem {}

impl PartialOrd for CosItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CosItem {
    fn cmp(&self, other: &Self) -> Ordering {
        self.last_modified.cmp(&other.last_modified)
    }
}

impl Tabled for CosItem {
    const LENGTH: usize = 3;
    fn headers() -> Vec<Cow<'static, str>> {
        vec![
            Borrowed("File Path"),
            Borrowed("Modified"),
            Borrowed("Size"),
        ]
    }
    fn fields(&self) -> Vec<Cow<'_, str>> {
        let human_size = format_size(self.size, DECIMAL);
        let last_modified = self.last_modified.format("%Y-%m-%d %H:%M").to_string();
        vec![
            self.key.clone().into(),
            last_modified.into(),
            human_size.into(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::object_key;

    #[test]
    fn test_object_key() {
        assert_eq!(object_key("db", "a.7z"), "db/a.7z");
        assert_eq!(object_key("db/", "a.7z"), "db/a.7z");
        assert_eq!(object_key("", "a.7z"), "a.7z");
        assert_eq!(object_key("db", ""), "db/");
    }
}
