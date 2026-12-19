use rmcp::schemars;
use serde::Serialize;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct VaultList {
    pub vaults: Vec<String>,
}
