use super::*;
use obsidian_vaults::content_revision;

#[derive(Default)]
struct Fixture {
    journal: Journal,
    index: Index,
    start: Option<Instant>,
}

impl Fixture {
    fn scan(&mut self, seconds: u64, edits: &[(&str, Option<&str>)]) {
        for &(path, body) in edits {
            let id = FileId {
                vault: "A".into(),
                path: path.into(),
            };
            if self.start.is_some() {
                self.journal.stage(&self.index, &id);
            }
            match body {
                Some(text) => self.index.insert(id, text.to_owned()),
                None => self.index.remove(&id),
            }
        }
        let offset = Duration::from_secs(seconds);
        let tick = *self.start.get_or_insert_with(Instant::now) + offset;
        self.journal
            .confirm(&self.index, SystemTime::UNIX_EPOCH + offset, tick);
    }

    fn baseline(&self) -> String {
        self.journal
            .page(None, 1, SystemTime::UNIX_EPOCH)
            .unwrap()
            .next_cursor
    }

    fn page(&self, token: &str, limit: usize) -> ChangePage {
        self.journal
            .page(Some(token), limit, SystemTime::UNIX_EPOCH)
            .unwrap()
    }
}

#[test]
fn either_order_preserves_mid_move_baselines_and_pagination() {
    for create_first in [true, false] {
        let mut f = Fixture::default();
        f.scan(
            0,
            &[("Old.md", Some("source")), ("Other.md", Some("first"))],
        );
        let before = f.baseline();
        let create = ("New.md", Some("source"));
        let remove = ("Old.md", None);
        f.scan(1, &[if create_first { create } else { remove }]);
        let between = f.baseline();
        f.scan(2, &[("Other.md", Some("edited"))]);
        f.scan(3, &[if create_first { remove } else { create }]);
        let after = f.baseline();
        let early = f.page(&before, 1);
        assert!(early.changes.is_empty() && !early.has_more);
        assert_eq!(early.next_cursor, before);
        f.scan(5, &[]);
        let first = f.page(&before, 1);
        assert_eq!(first.changes[0].kind, "modified");
        assert!(first.has_more);
        let second = f.page(&first.next_cursor, 1);
        assert!(!second.has_more);
        let event = &second.changes[0];
        assert_eq!(event.kind, "renamed");
        assert_eq!(event.path, "New.md");
        assert_eq!(event.previous_path.as_deref(), Some("Old.md"));
        assert_eq!(
            event.observed_at,
            SystemTime::UNIX_EPOCH + Duration::from_secs(3)
        );
        let middle = f.page(&between, 10);
        assert_eq!(middle.changes.len(), 2);
        let tail = &middle.changes[1];
        assert_eq!(tail.kind, if create_first { "removed" } else { "created" });
        assert_eq!(tail.path, if create_first { "Old.md" } else { "New.md" });
        assert!(tail.previous_path.is_none() && tail.similarity.is_none());
        assert!(f.page(&after, 10).changes.is_empty());
        f.scan(9, &[]);
        assert!(f.page(&second.next_cursor, 1).changes.is_empty());
    }
}

fn compare(old: &str, new: &str, destination: &str) -> Vec<Change> {
    let mut f = Fixture::default();
    f.scan(0, &[("Draft.md", Some(old))]);
    let token = f.baseline();
    f.scan(1, &[("Draft.md", None)]);
    f.scan(5, &[(destination, Some(new))]);
    f.scan(9, &[]);
    f.page(&token, 10).changes
}

const BODY: &str = "After the early morning briefing our research team sailed through the bay to collect water samples at several distinct depths along the northern shoreline near the lighthouse.";

#[test]
fn edited_moves_need_distinctive_content_and_support_at_lower_similarity() {
    let edited = BODY.replace("samples", "measurements");
    let new = format!("---\nstatus: done\n---\n{edited}");
    let changes = compare(BODY, &new, "Notes/Draft.md");
    assert_eq!(changes.len(), 1);
    let event = &changes[0];
    assert_eq!(event.kind, "renamed");
    assert_eq!(event.rename_basis, Some("similar"));
    assert!((0.75..0.90).contains(&event.similarity.unwrap()));
    assert_eq!(event.previous_revision, Some(content_revision(BODY)));
    assert_eq!(event.revision, Some(content_revision(&new)));
    assert_eq!(compare(BODY, &new, "Elsewhere.md").len(), 2);
    let heading = "# Expedition\n";
    assert_eq!(
        compare(
            &format!("{heading}{BODY}"),
            &format!("{heading}{edited}"),
            "Final.md"
        )
        .len(),
        1
    );
    let appended = format!("{BODY} Tomorrow.");
    assert_eq!(
        compare(BODY, &appended, "Final.md")[0].rename_basis,
        Some("similar")
    );
    assert_eq!(compare("one", "two", "Notes/Draft.md").len(), 2);
    assert_eq!(compare("", "", "Empty.md").len(), 2);
    assert_eq!(
        compare(&"template ".repeat(100), &"template ".repeat(99), "New.md").len(),
        2
    );
}

#[test]
fn duplicates_close_competitors_and_different_daily_dates_stay_separate() {
    for (a, b) in [
        (BODY.to_owned(), BODY.to_owned()),
        (format!("{BODY} North"), format!("{BODY} South")),
    ] {
        let mut f = Fixture::default();
        f.scan(
            0,
            &[("Source.md", Some(BODY)), ("2025-01-01.md", Some("daily"))],
        );
        let token = f.baseline();
        f.scan(1, &[("A.md", Some(&a)), ("2025-01-01.md", None)]);
        f.scan(2, &[("B.md", Some(&b)), ("2025-01-02.md", Some("daily"))]);
        f.scan(3, &[("Source.md", None)]);
        f.scan(5, &[]);
        f.scan(7, &[]);
        let page = f.page(&token, 10);
        assert_eq!(page.changes.len(), 5);
        assert!(page.changes.iter().all(|e| e.kind != "renamed"));
    }
}

#[test]
fn a_new_note_can_move_before_its_creation_is_published() {
    let mut f = Fixture::default();
    f.scan(0, &[]);
    let start = f.baseline();
    f.scan(1, &[("Original.md", Some("fresh"))]);
    f.scan(3, &[("Original.md", None), ("Moved.md", Some("fresh"))]);
    f.scan(5, &[]);
    f.scan(7, &[]);
    let page = f.page(&start, 10);
    assert_eq!(page.changes.len(), 2);
    assert_eq!(page.changes[0].kind, "created");
    assert_eq!(page.changes[1].kind, "renamed");
    assert_eq!(
        page.changes[1].previous_path.as_deref(),
        Some("Original.md")
    );
    assert_eq!(page.changes[1].path, "Moved.md");
}

#[test]
fn expired_pairs_and_reused_paths_do_not_rewrite_history() {
    let mut f = Fixture::default();
    f.scan(0, &[("A.md", Some("note"))]);
    let start = f.baseline();
    f.scan(1, &[("A.md", None)]);
    f.scan(6, &[("B.md", Some("note"))]);
    let page = f.page(&start, 10);
    assert_eq!(page.changes.len(), 1);
    assert_eq!(page.changes[0].kind, "removed");
    f.scan(10, &[]);
    assert_eq!(f.page(&page.next_cursor, 10).changes[0].kind, "created");
    f.scan(11, &[("B.md", None)]);
    f.scan(12, &[("B.md", Some("replacement")), ("C.md", Some("note"))]);
    f.scan(16, &[]);
    let all = f.page(&start, 10);
    assert_eq!(all.changes.len(), 5);
    assert!(all.changes.iter().all(|e| e.kind != "renamed"));
}
