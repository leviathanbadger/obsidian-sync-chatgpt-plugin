use std::time::{SystemTime, UNIX_EPOCH};

use rmcp::schemars;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Receipt {
    nonce: String,
    receipt_id: String,
}

impl Receipt {
    pub(super) fn issue(nonce: String) -> Self {
        let receipt_id = Uuid::new_v4().to_string();
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        eprintln!("timestamp={timestamp} receipt_id={receipt_id}");
        Self { nonce, receipt_id }
    }
}
