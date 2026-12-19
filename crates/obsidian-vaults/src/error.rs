use thiserror::Error;

/// Errors deliberately omit private vault names and host paths.
#[derive(Debug, Error, PartialEq, Eq, Clone, Copy)]
pub enum VaultError {
    #[error("Configure at least one vault")]
    Empty,
    #[error("Expected unique vault directory names under /vaults")]
    InvalidName,
    #[error("Configured vault missing or inaccessible (expected .obsidian directory)")]
    MissingMount,
    #[error("Unknown vault. Use list_vaults to see configured names.")]
    UnknownVault,
    #[error("Use a relative path with / separators and no hidden or parent components")]
    InvalidPath,
    #[error("Entry not found or inaccessible")]
    Inaccessible,
    #[error("Entry not found or inaccessible")]
    Missing,
    #[error("Expected a regular UTF-8 text file")]
    NotText,
    #[error("File exceeds the 256 KiB read limit")]
    TooLarge,
    #[error("Expected a valid calendar date in YYYY-MM-DD format")]
    InvalidDate,
    #[error("start_date must be on or before end_date")]
    DateOrder,
    #[error("Unsupported daily note settings. Use read_file with the vault-relative path.")]
    DailySettings,
}

impl From<std::io::Error> for VaultError {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::Missing
        } else {
            Self::Inaccessible
        }
    }
}
