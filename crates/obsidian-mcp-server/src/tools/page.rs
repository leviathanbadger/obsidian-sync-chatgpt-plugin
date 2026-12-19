use obsidian_search::WatchedIndex;
use std::{
    hash::{BuildHasher, Hash, RandomState},
    sync::LazyLock,
};

const STALE: &str =
    "Invalid or stale cursor. Restart with the same vault and filters and no cursor.";
// Cursors are process-local. Reusing a generation after a restart must not
// silently resume a different result set.
static KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

pub(super) struct Page<'a> {
    index: &'a WatchedIndex,
    vault: &'a str,
    generation: u64,
    scope: u64,
    pub offset: usize,
}

impl<'a> Page<'a> {
    pub fn start(
        index: &'a WatchedIndex,
        vault: &'a str,
        filter: impl Hash,
        cursor: Option<&str>,
    ) -> Result<Self, &'static str> {
        let generation = index.status(vault)?.generation;
        let scope = KEYS.hash_one((vault, filter, generation));
        let mut page = Self {
            index,
            vault,
            generation,
            scope,
            offset: 0,
        };
        if let Some(token) = cursor {
            let offset = token
                .split_once('.')
                .and_then(|(s, _)| s.parse().ok())
                .ok_or(STALE)?;
            if page.token(offset) != token {
                return Err(STALE);
            }
            page.offset = offset;
        }
        Ok(page)
    }

    fn token(&self, offset: usize) -> String {
        format!("{offset}.{:016x}", KEYS.hash_one((self.scope, offset)))
    }

    pub fn finish(self, count: usize, more: bool) -> Result<Option<String>, &'static str> {
        if self.index.status(self.vault)?.generation != self.generation {
            return Err(STALE);
        }
        Ok(more.then(|| self.token(self.offset + count)))
    }
}
