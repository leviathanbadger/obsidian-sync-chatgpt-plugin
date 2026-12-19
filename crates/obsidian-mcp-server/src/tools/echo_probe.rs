mod receipt;

pub(crate) use receipt::Receipt;
use rmcp::schemars;
use serde::Deserialize;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Probe {
    #[schemars(length(min = 1, max = 64))]
    nonce: String,
}

impl Probe {
    pub(crate) fn run(self) -> Result<Receipt, String> {
        if self.nonce.trim().is_empty() || self.nonce.chars().count() > 64 {
            return Err("Expected a non-blank nonce of 1-64 characters".into());
        }
        Ok(Receipt::issue(self.nonce))
    }
}

#[cfg(test)]
mod tests {
    use super::Probe;

    #[test]
    fn counts_unicode_characters_instead_of_bytes() {
        let nonce = "é".repeat(64);
        assert!(Probe { nonce }.run().is_ok());
        let nonce = "é".repeat(65);
        assert!(Probe { nonce }.run().is_err());
    }

    #[test]
    fn rejects_blank_input() {
        for nonce in ["", " ", "\t\n"] {
            let probe = Probe {
                nonce: nonce.into(),
            };
            assert!(probe.run().is_err());
        }
    }
}
