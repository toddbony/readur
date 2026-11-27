//! Post-OCR webhook (scanstation fork patch): a fire-and-forget POST telling a
//! downstream classifier that a document's OCR has just committed, so it can
//! name and label the document seconds later instead of on its poll timer.
//!
//! Off unless `READUR_OCR_WEBHOOK_URL` is set. It is read from the environment
//! rather than `Config` on purpose: the fork carries this patch, and one
//! `Environment=` line in the systemd unit is the whole switch. Unset, it costs
//! one environment lookup per completed document.
//!
//! Called only from `stored()`, i.e. after the claim-guarded OCR write has
//! committed. A cancelled job, or a result discarded because its claim was
//! lost, never fires it.
//!
//! No retries, a 2 s ceiling, the result logged at debug and dropped: the
//! consumer's own timer sweep is the backstop for every miss, so a delivery
//! guarantee here would buy nothing and cost a queue. The payload carries ids
//! and the owner's username only, never document text.

use tracing::debug;
use uuid::Uuid;

use super::OcrQueueService;

/// Environment variable holding the webhook URL. Unset or empty disables it.
pub(crate) const WEBHOOK_ENV: &str = "READUR_OCR_WEBHOOK_URL";

/// Body of the POST: `{"document_id": "<uuid>", "account": "<username>"}`.
/// `account` is the owner's username, which the classifier keys its token and
/// rules on.
pub(crate) fn webhook_payload(document_id: Uuid, account: &str) -> serde_json::Value {
    serde_json::json!({ "document_id": document_id, "account": account })
}

/// The configured webhook URL, if any.
fn webhook_url() -> Option<String> {
    std::env::var(WEBHOOK_ENV).ok().filter(|u| !u.trim().is_empty())
}

impl OcrQueueService {
    /// Notifies the webhook, if configured, that `document_id`'s OCR committed.
    /// Never fails and never blocks the OCR worker beyond the owner lookup.
    pub(super) async fn notify_ocr_committed(&self, document_id: Uuid, user_id: Option<Uuid>) {
        let Some(url) = webhook_url() else {
            return;
        };
        let account = match user_id {
            Some(uid) => self.db.get_user_by_id(uid).await.ok().flatten().map(|u| u.username),
            None => None,
        };
        let Some(account) = account else {
            debug!("ocr webhook: no username resolvable for document {}", document_id);
            return;
        };
        tokio::spawn(async move {
            let sent = reqwest::Client::new()
                .post(&url)
                .json(&webhook_payload(document_id, &account))
                .timeout(std::time::Duration::from_secs(2))
                .send()
                .await;
            match sent {
                Ok(r) => debug!("ocr webhook for {}: {}", document_id, r.status()),
                Err(e) => debug!("ocr webhook for {} failed: {}", document_id, e),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_carries_only_id_and_account() {
        let id = Uuid::new_v4();
        let p = webhook_payload(id, "personal");
        assert_eq!(p["document_id"], serde_json::json!(id));
        assert_eq!(p["account"], "personal");
        assert_eq!(p.as_object().unwrap().len(), 2, "no document text or other fields");
    }

    #[tokio::test]
    async fn posts_payload_to_configured_url() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            sock.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let id = Uuid::new_v4();
        let resp = reqwest::Client::new()
            .post(format!("http://{}/hook", addr))
            .json(&webhook_payload(id, "pennypop"))
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 204);
        let req = server.await.unwrap();
        assert!(req.starts_with("POST /hook"));
        assert!(req.contains(&id.to_string()) && req.contains("\"account\":\"pennypop\""));
    }
}
