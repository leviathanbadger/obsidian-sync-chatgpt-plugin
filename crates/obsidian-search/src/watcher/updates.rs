//! Bounded wakeups, never a source of data. Recheck the guarded snapshot
//! after a relevant update or a burst that overflowed the receiver.
use super::{Arc, FileId, WatchedIndex};
use tokio::sync::broadcast::{self, error::RecvError};

#[derive(Clone)]
enum Update {
    File(Arc<FileId>),
    Vault(String),
}

pub(super) struct Publisher(broadcast::Sender<Update>);

impl Default for Publisher {
    fn default() -> Self {
        Self(broadcast::channel(64).0)
    }
}

impl Publisher {
    pub(super) fn file(&self, file: &Arc<FileId>) {
        let _ = self.0.send(Update::File(file.clone()));
    }

    pub(super) fn vault(&self, name: &str) {
        let _ = self.0.send(Update::Vault(name.to_owned()));
    }
}

pub struct MediaUpdates(broadcast::Receiver<Update>);

impl WatchedIndex {
    /// Subscribe before reading the initial snapshot to avoid lost completions.
    pub fn media_updates(&self) -> Result<MediaUpdates, &'static str> {
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        Ok(MediaUpdates(state.updates.0.subscribe()))
    }
}

impl MediaUpdates {
    pub async fn changed(&mut self, vault: &str, path: &str) -> Result<(), &'static str> {
        loop {
            match self.0.recv().await {
                Ok(Update::File(id)) if id.vault != vault || id.path != path => continue,
                Ok(Update::Vault(name)) if name != vault => continue,
                Err(RecvError::Closed) => return Err("Search index unavailable"),
                Ok(_) | Err(RecvError::Lagged(_)) => return Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scoped_wakeup_survives_races_and_overflow() {
        let publisher = Publisher::default();
        let mut updates = MediaUpdates(publisher.0.subscribe());
        let file = Arc::new(FileId {
            vault: "A".into(),
            path: "Note.md".into(),
        });
        publisher.vault("B");
        publisher.file(&file);
        publisher.vault("A");
        updates.changed("A", "Other.md").await.unwrap();
        assert!(updates.0.is_empty());
        publisher.file(&file);
        updates.changed("A", "Note.md").await.unwrap();
        for _ in 0..100 {
            publisher.vault("B");
        }
        updates.changed("A", "Note.md").await.unwrap();
    }
}
