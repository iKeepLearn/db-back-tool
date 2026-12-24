use super::Notify;
use reqwest::{
    Client,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use serde::Serialize;
use std::time::Duration;
use tracing::{error, info};

pub struct WebHookNotify {
    pub client: reqwest::Client,
    pub url: String,
    pub token: Option<String>,
}

/// webhook 无响应时不能让备份任务一直挂着。
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize)]
pub struct WebHookSendData {
    pub title: String,
    pub message: String,
}

impl WebHookSendData {
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
        }
    }
}

impl WebHookNotify {
    pub fn new(url: impl Into<String>, token: Option<String>) -> Self {
        let client = if let Some(t) = token.clone() {
            Client::builder()
                .default_headers({
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        AUTHORIZATION,
                        HeaderValue::from_str(&format!("Bearer {}", t)).unwrap(),
                    );
                    headers
                })
                .timeout(TIMEOUT)
                .build()
                .unwrap()
        } else {
            Client::builder().timeout(TIMEOUT).build().unwrap()
        };
        WebHookNotify {
            client,
            url: url.into(),
            token,
        }
    }
}

impl WebHookNotify {
    /// 发通知但不影响命令结果：发送失败只记日志。
    pub async fn send_or_log(&self, message: impl Into<String>) {
        let data = WebHookSendData::new("备份进度", message);
        if let Err(e) = self.send(data).await {
            error!("Failed to send notification: {}", e);
        }
    }
}

#[async_trait::async_trait]
impl Notify for WebHookNotify {
    type SendData = WebHookSendData;
    type Error = reqwest::Error;
    async fn send(&self, data: Self::SendData) -> Result<(), Self::Error> {
        let res = self.client.post(&self.url).json(&data).send().await?;
        if res.status().is_success() {
            info!("Notification sent successfully");
        } else {
            error!("Failed to send notification {:?}", res.text().await);
        }
        Ok(())
    }
}
