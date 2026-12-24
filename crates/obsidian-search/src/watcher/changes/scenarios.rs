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

impl Fixture {
    fn tasks(
        &self,
        cursor: Option<&str>,
        limit: usize,
        selection: &tasks::Selection,
    ) -> TaskChanges {
        self.journal
            .task_page("A", cursor, limit, selection)
            .unwrap()
    }
}

#[test]
fn resume_a_pending_rename_and_replay_both_sides_of_the_baseline() {
    let mut f = Fixture::default();
    f.scan(0, &[("Old.md", Some("Same body"))]);
    let before = f.baseline();
    f.scan(1, &[("Old.md", None)]);
    let middle = f.baseline();
    let bytes = serde_json::to_vec(&f.journal).unwrap();
    f.journal = serde_json::from_slice(&bytes).unwrap();
    f.start = Some(Instant::now());
    f.scan(1, &[("New.md", Some("Same body"))]);
    f.scan(6, &[]);
    f.journal = serde_json::from_slice(&serde_json::to_vec(&f.journal).unwrap()).unwrap();
    assert_eq!(f.page(&before, 10).changes[0].kind, "renamed");
    assert_eq!(f.page(&middle, 10).changes[0].kind, "created");
}

#[test]
fn tasks_track_marker_edits_and_moves_without_text_or_line_shift_noise() {
    let mut f = Fixture::default();
    let all = tasks::Selection::default();
    f.scan(
        0,
        &[(
            "Plan.md",
            Some("# List\n- [ ] Parent\n\t- [ ] Child\n- [ ] Other"),
        )],
    );
    let start = f.tasks(None, 20, &all);
    assert!(start.baseline && start.changes.is_empty());
    f.scan(
        1,
        &[(
            "Plan.md",
            Some("Intro\n# List\n- [ ] Parent\n\t- [ ] Child\n- [ ] Other"),
        )],
    );
    f.scan(
        2,
        &[(
            "Plan.md",
            Some("Intro\n# List\n- [ ] Parent\n\t- [X] Child ✅ 2026-01-02\n- [ ] Other"),
        )],
    );
    f.scan(
        3,
        &[(
            "Plan.md",
            Some("Intro\n# List\n- [ ] Parent\n\t- [ ] Child\n- [ ] Other"),
        )],
    );
    f.scan(
        4,
        &[(
            "Plan.md",
            Some("Intro\n# List\n- [ ] Parent\n- [ ] Other\n\t- [ ] Child"),
        )],
    );
    f.scan(
        5,
        &[(
            "Plan.md",
            Some("Intro\n# List\n- [ ] Parent\n- [ ] Other\n\t- [-] Revised"),
        )],
    );
    let page = f.tasks(Some(&start.next_cursor), 20, &all);
    assert_eq!(
        page.changes.iter().map(|r| r.kind).collect::<Vec<_>>(),
        ["completed", "reopened", "moved", "updated"]
    );
    let moved = &page.changes[2];
    assert_eq!(
        (moved.previous_parent_line, moved.parent_line, moved.depth),
        (Some(3), Some(4), 1)
    );
    assert_eq!(page.changes[3].status, crate::tasks::Status::Custom);
    let json = serde_json::to_string(&page).unwrap();
    assert!(!json.contains("Child") && !json.contains("List") && !json.contains("Revised"));
}

#[test]
fn filtered_task_pages_resume_inside_one_edit_and_match_both_sides() {
    let mut f = Fixture::default();
    let select = |titles: &[&str], descendants| {
        let path: Vec<_> = titles.iter().map(|s| s.to_string()).collect();
        tasks::Selection::new(Some(&path), Some(descendants)).unwrap()
    };
    let section = select(&["List", "Home"], true);
    let direct = select(&["Home"], false);
    f.scan(
        0,
        &[(
            "Plan.md",
            Some("# List\n## Home\n- [ ] Wash\n### More\n- [ ] A\n- [ ] B"),
        )],
    );
    let start = f.tasks(None, 1, &section).next_cursor;
    let exact = f.tasks(None, 1, &direct).next_cursor;
    f.scan(
        1,
        &[(
            "Plan.md",
            Some("# List\n## Home\n### More\n- [ ] C\n## Work\n- [ ] Wash"),
        )],
    );
    assert!(f.journal.task_page("A", Some(&start), 1, &direct).is_err());
    let mut cursor = start;
    let mut kinds = Vec::new();
    loop {
        let page = f.tasks(Some(&cursor), 1, &section);
        kinds.push(page.changes[0].kind);
        cursor = page.next_cursor;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(kinds, ["added", "moved", "removed", "removed"]);
    let page = f.tasks(Some(&exact), 20, &direct);
    assert_eq!(page.changes.len(), 1);
    assert_eq!(page.changes[0].kind, "moved");
}

#[test]
fn duplicate_tasks_and_note_renames_preserve_the_right_baseline() {
    let mut f = Fixture::default();
    let all = tasks::Selection::default();
    let old = "- [ ] Same\n- [ ] Same\n- [x] Same";
    let new = "- [x] Same\n- [ ] Same\n- [x] Same";
    f.scan(0, &[("A.md", Some(old))]);
    let start = f.tasks(None, 10, &all).next_cursor;
    f.scan(1, &[("A.md", Some(new))]);
    f.scan(2, &[("A.md", None)]);
    let middle = f.tasks(None, 10, &all).next_cursor;
    f.scan(3, &[("B.md", Some(new))]);
    f.scan(7, &[]);
    let page = f.tasks(Some(&start), 10, &all);
    assert_eq!(page.changes.len(), 1);
    assert_eq!(page.changes[0].kind, "completed");
    assert_eq!(
        (page.changes[0].previous_line, page.changes[0].line),
        (Some(1), 1)
    );
    let tail = f.tasks(Some(&middle), 10, &all);
    assert_eq!(tail.changes.len(), 3);
    assert!(
        tail.changes
            .iter()
            .all(|r| r.kind == "added" && r.path == "B.md")
    );
    f.scan(8, &[("B.md", None)]);
    f.scan(13, &[]);
    let removed = f.tasks(Some(&tail.next_cursor), 10, &all);
    assert_eq!(removed.changes.len(), 3);
    assert!(
        removed
            .changes
            .iter()
            .all(|r| r.kind == "removed" && r.revision.is_none() && r.previous_revision.is_some())
    );
}

#[test]
fn oversized_task_changes_expire_task_history_only() {
    let mut f = Fixture::default();
    let all = tasks::Selection::default();
    f.scan(0, &[("Plan.md", Some("Intro"))]);
    let notes = f.baseline();
    let start = f.tasks(None, 10, &all).next_cursor;
    f.scan(1, &[("Plan.md", Some(&"- [ ] line\n".repeat(1025)))]);
    assert!(f.journal.task_page("A", Some(&start), 10, &all).is_err());
    assert_eq!(f.page(&notes, 10).changes.len(), 1);
    assert!(f.tasks(None, 10, &all).baseline);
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

#[test]
fn typed_properties_track_each_revision_without_reporting_body_or_yaml_formatting() {
    let mut f = Fixture::default();
    f.scan(0, &[]);
    let start = f.baseline();
    let versions = [
        "---\nstate:\n---\nbody",
        "---\nstate: false\n---\nbody",
        "---\nstate: 'false'\n---\nbody",
        "---\nstate: {a: 1, b: [2]}\n---\nbody",
        "---\nstate: {b: [2], a: 1}\n---\nedited",
        "---\nstate: {b: [3], a: 1}\n---\nedited",
        "---\nother: true\n---\nedited",
        "---\nstate: 2\n---\nedited",
    ];
    for (i, text) in versions.iter().enumerate() {
        f.scan(i as u64 + 1, &[("X.md", Some(text))]);
    }
    f.scan(9, &[("X.md", None)]);
    f.scan(14, &[]);
    let changes = f.page(&start, 20).changes;
    let props: Vec<_> = changes
        .iter()
        .filter_map(|c| c.property_change("state", None, None))
        .collect();
    assert_eq!(props.len(), 8);
    assert_eq!(props[0].kind, "added");
    assert_eq!(props[0].previous_type, None);
    assert_eq!(props[0].current_type, Some("null"));
    assert_eq!(props[1].current_type, Some("boolean"));
    assert_eq!(props[2].current_type, Some("string"));
    assert_eq!(props[4].kind, "updated");
    assert_eq!(props[5].kind, "removed");
    assert_eq!(props[7].previous_type, Some("number"));
    assert!(
        changes[0]
            .property_change("state", Some(&serde_json::Value::Null), None)
            .is_none()
    );
    assert!(
        changes[1]
            .property_change("state", Some(&serde_json::Value::Null), Some(&false.into()))
            .is_some()
    );
    assert!(
        changes[1]
            .property_change("state", None, Some(&"false".into()))
            .is_none()
    );
    assert!(
        changes
            .iter()
            .all(|c| c.property_change("State", None, None).is_none())
    );
}

#[test]
fn invalid_yaml_does_not_invent_removals_or_additions() {
    let mut f = Fixture::default();
    let valid = "---\nstate: open\n---\nbody";
    f.scan(0, &[("X.md", Some(valid))]);
    let start = f.baseline();
    f.scan(1, &[("X.md", Some("---\nstate: [\n---\nbody"))]);
    f.scan(2, &[("X.md", Some(valid))]);
    f.scan(
        3,
        &[("X.md", Some("---\ntags: [2]\nstate: done\n---\nbody"))],
    );
    let changes = f.page(&start, 5).changes;
    assert_eq!(changes.len(), 3);
    assert!(
        changes[..2]
            .iter()
            .all(|c| c.property_change("state", None, None).is_none())
    );
    assert_eq!(
        changes[2]
            .property_change("state", None, None)
            .unwrap()
            .kind,
        "updated"
    );
}

#[test]
fn rename_compares_original_properties_and_preserves_mid_move_baselines() {
    let old = format!("---\nstate: open\n---\n{BODY}");
    let new = format!("---\nstate: done\n---\n{BODY}");
    assert!(
        compare(&old, &old, "New.md")[0]
            .property_change("state", None, None)
            .is_none()
    );
    for create_first in [true, false] {
        let mut f = Fixture::default();
        f.scan(0, &[("Old.md", Some(&old))]);
        let before = f.baseline();
        let create = ("New.md", Some(new.as_str()));
        let remove = ("Old.md", None);
        f.scan(1, &[if create_first { create } else { remove }]);
        let between = f.baseline();
        f.scan(2, &[if create_first { remove } else { create }]);
        f.scan(6, &[]);
        let moved = &f.page(&before, 1).changes[0];
        assert_eq!(moved.kind, "renamed");
        assert_eq!(
            moved
                .property_change("state", Some(&"open".into()), Some(&"done".into()))
                .unwrap()
                .kind,
            "updated"
        );
        let tail = &f.page(&between, 1).changes[0];
        assert_eq!(
            tail.property_change("state", None, None).unwrap().kind,
            if create_first { "removed" } else { "added" }
        );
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
