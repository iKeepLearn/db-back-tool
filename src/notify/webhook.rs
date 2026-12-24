use super::Notify;
use crate::error::Error;
use reqwest::{
    Client,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use serde::Serialize;
use std::time::Duration;
use tracing::{error, info};

#[derive(Clone)]
pub struct WebHookNotify {
    pub client: reqwest::Client,
    pub url: String,
    pub token: Option<String>,
}

/// Do not let backup tasks hang when the webhook is unresponsive.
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
    pub fn new(url: impl Into<String>, token: Option<String>) -> crate::error::Result<Self> {
        let builder = Client::builder().timeout(TIMEOUT);
        let client = if let Some(t) = token.clone() {
            let header = HeaderValue::from_str(&format!("Bearer {}", t))
                .map_err(|e| Error::Notification(format!("Invalid webhook token: {e}")))?;
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, header);
            builder
                .default_headers(headers)
                .timeout(TIMEOUT)
                .build()
                .map_err(|e| Error::Notification(format!("Failed to create webhook client: {e}")))?
        } else {
            builder
                .build()
                .map_err(|e| Error::Notification(format!("Failed to create webhook client: {e}")))?
        };
        Ok(WebHookNotify {
            client,
            url: url.into(),
            token,
        })
    }
}

impl WebHookNotify {
    /// Send a notification without affecting the command result; log failures.
    pub async fn send_or_log(&self, message: impl Into<String>) {
        let data = WebHookSendData::new("Backup progress", message);
        if let Err(e) = self.send(data).await {
            error!("Failed to send notification: {}", e);
        }
    }
}

#[async_trait::async_trait]
impl Notify for WebHookNotify {
    type SendData = WebHookSendData;
    type Error = Error;
    async fn send(&self, data: Self::SendData) -> std::result::Result<(), Self::Error> {
        let res = self
            .client
            .post(&self.url)
            .json(&data)
            .send()
            .await
            .map_err(|e| Error::Notification(e.to_string()))?;
        if res.status().is_success() {
            info!("Notification sent successfully");
            Ok(())
        } else {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            error!(
                "Failed to send notification: status={} body={:?}",
                status, body
            );
            Err(Error::Notification(format!("HTTP {status}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::Notify;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn test_invalid_token_is_error() {
        let result = WebHookNotify::new("http://127.0.0.1", Some("bad\ntoken".to_string()));
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_http_error_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            socket
                .write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });

        let notify = WebHookNotify::new(format!("http://{addr}/hook"), None).unwrap();
        let result = notify.send(WebHookSendData::new("t", "m")).await;

        assert!(result.is_err());
        server.await.unwrap();
    }
}
