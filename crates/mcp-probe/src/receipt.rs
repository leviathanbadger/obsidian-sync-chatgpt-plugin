use std::time::{SystemTime, UNIX_EPOCH};

use rmcp::schemars;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize, schemars::JsonSchema)]
pub struct Receipt {
    nonce: String,
    receipt_id: String,
    #[serde(skip)]
    timestamp: u64,
}

impl Receipt {
    pub(super) fn issue(nonce: String) -> Self {
        let receipt_id = Uuid::new_v4().to_string();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let receipt = Self {
            nonce,
            receipt_id,
            timestamp,
        };
        eprintln!("{}", receipt.log_entry());
        receipt
    }

    pub fn log_entry(&self) -> String {
        format!(
            "timestamp={} receipt_id={}",
            self.timestamp, self.receipt_id
        )
    }
}
