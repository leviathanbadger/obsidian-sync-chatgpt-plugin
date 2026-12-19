//! Offline JSON Lines adapter for comparing retrieval on synthetic note corpora.
use obsidian_search::{FileId, Index};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Corpus {
    notes: Vec<String>,
    queries: Vec<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for line in io::stdin().lock().lines() {
        let corpus: Corpus = serde_json::from_str(&line?)?;
        let mut index = Index::default();
        for (i, text) in corpus.notes.into_iter().enumerate() {
            index.insert(
                FileId {
                    vault: "fixture".into(),
                    path: format!("n{i:04}.md"),
                },
                text,
            );
        }
        let mut ranks = Vec::new();
        for query in corpus.queries {
            let hits = index.search(&query, None, 50)?;
            ranks.push(
                hits.into_iter()
                    .map(|hit| hit.file.path)
                    .collect::<Vec<_>>(),
            );
        }
        println!("{}", serde_json::to_string(&ranks)?);
    }
    Ok(())
}
