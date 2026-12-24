use super::*;
use crate::tests::{fixture, request};

fn query(cfg: &Config, cursor: Option<&str>) -> ChangeQuery {
    ChangeQuery {
        vault: cfg.vault.clone(),
        cursor: cursor.map(str::to_owned),
        limit: None,
    }
}
fn page(cfg: &Config, cursor: Option<&str>) -> ChangePage {
    cfg.change_page(query(cfg, cursor)).unwrap()
}
fn statuses(page: &ChangePage) -> Vec<State> {
    page.changes.iter().map(|c| c.status).collect()
}

#[test]
fn ordered_paging_is_durable_and_replays_are_silent() {
    let (_base, cfg) = fixture();
    let cursor = page(&cfg, None).next_cursor;
    let mut req = request(&cfg);
    for invalid in ["", "my secret", "a/b", &"b".repeat(81)] {
        req.client_reference = Some(invalid.into());
        assert!(cfg.preview(req.clone()).is_err());
    }
    req.client_reference = Some("run.2026_01-3".into());
    let id = cfg.preview(req.clone()).unwrap().proposal_id;
    assert_eq!(cfg.preview(req.clone()).unwrap().proposal_id, id);
    req.client_reference = Some("another".into());
    assert!(cfg.preview(req).is_err());
    cfg.submit(&id).unwrap();
    assert_eq!(
        cfg.queued().unwrap()[0].client_reference.as_deref(),
        Some("run.2026_01-3")
    );
    cfg.cancel(&id).unwrap();
    cfg.cancel(&id).unwrap();
    let mut q = query(&cfg, Some(&cursor));
    q.limit = Some(1);
    let first = cfg.change_page(q).unwrap();
    assert!(first.has_more);
    assert_eq!(statuses(&first), [State::Preview]);
    let c = &first.changes[0];
    assert_eq!(c.previous_status, None);
    assert_eq!(c.operations["copy_task"], 1);
    let rest = page(&cfg.clone(), Some(&first.next_cursor));
    assert!(!rest.has_more);
    assert_eq!(statuses(&rest), [State::AwaitingApproval, State::Cancelled]);
    assert_eq!(
        rest.changes[1].previous_status,
        Some(State::AwaitingApproval)
    );
    assert!(
        rest.changes
            .iter()
            .all(|c| c.client_reference.as_deref() == Some("run.2026_01-3"))
    );
    let raw = serde_json::to_string(&rest).unwrap();
    for private in [
        "Source.md",
        "idempotency_key",
        "before_revision",
        "Temp",
        "inserted",
        "block_ref",
    ] {
        assert!(!raw.contains(private));
    }
    assert!(page(&cfg, Some(&rest.next_cursor)).changes.is_empty());
    assert!(page(&cfg, None).changes.is_empty());
}

#[test]
fn in_flight_publication_only_becomes_uncertain_if_guard_is_lost() {
    let (_base, cfg) = fixture();
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    let cursor = page(&cfg, None).next_cursor;
    let guard = cfg
        .lock_file(&headless::publication_lock(&id).unwrap())
        .unwrap();
    let mut record = cfg.lookup(&id).unwrap();
    record.receipt.status = Status::RecoveryRequired;
    record.receipt.transfer = Some(Transfer::Uncertain { since: 1 });
    cfg.save(&record).unwrap();
    record.receipt.status = Status::SavedLocally;
    cfg.save(&record).unwrap();
    assert_eq!(
        statuses(&page(&cfg, Some(&cursor))),
        [State::Saving, State::Publishing]
    );
    drop(guard);
    assert_eq!(
        statuses(&page(&cfg, Some(&cursor))),
        [State::Saving, State::Publishing, State::Uncertain]
    );
    record.receipt.transfer = Some(Transfer::Reconciled { at: 2 });
    cfg.save(&record).unwrap();
    assert_eq!(
        statuses(&page(&cfg, Some(&cursor))),
        [
            State::Saving,
            State::Publishing,
            State::Uncertain,
            State::Reconciled
        ]
    );
}

#[test]
fn abandoned_intent_is_ignored_and_expiry_is_emitted_once() {
    let (_base, cfg) = fixture();
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    let cursor = page(&cfg, None).next_cursor;
    let mut r = cfg.lookup(&id).unwrap();
    let (guard, mut history, _) = cfg.history().unwrap();
    history.pending = Some(Pending {
        digest: [0; 32],
        relocated: false,
        change: r.change(Some(State::Preview), State::Denied),
        expires: None,
    });
    history.watching.get_mut(&id).unwrap().1 = Some(0);
    cfg.persist_history(&history).unwrap();
    drop(guard);
    let expired = page(&cfg, Some(&cursor));
    assert_eq!(statuses(&expired), [State::Expired]);
    r.receipt.status = Status::Expired;
    cfg.save(&r).unwrap();
    assert!(page(&cfg, Some(&expired.next_cursor)).changes.is_empty());
}

#[test]
fn eviction_and_policy_changes_invalidate_old_checkpoints() {
    let (_base, mut cfg) = fixture();
    let id = cfg.preview(request(&cfg)).unwrap().proposal_id;
    let cursor = page(&cfg, None).next_cursor;
    let r = cfg.lookup(&id).unwrap();
    let (guard, mut h, _) = cfg.history().unwrap();
    let change = r.change(None, State::Verified);
    for _ in 0..CAPACITY {
        h.append(change.clone(), None);
    }
    assert!(h.page(query(&cfg, Some(&cursor))).is_ok());
    h.append(change, None);
    assert_eq!(h.page(query(&cfg, Some(&cursor))).err(), Some(EXPIRED));
    drop(guard);
    cfg.allow_patches = !cfg.allow_patches;
    assert_eq!(
        cfg.change_page(query(&cfg, Some(&cursor))).err(),
        Some(EXPIRED)
    );
    assert!(page(&cfg, None).changes.is_empty());
}

#[test]
fn reassessment_keeps_the_label_through_verified_publication() {
    let (_base, cfg) = fixture();
    let mut req = request(&cfg);
    req.client_reference = Some("workflow".into());
    let id = cfg.preview(req).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    let cursor = page(&cfg, None).next_cursor;
    let path = cfg.root.join("List.md");
    std::fs::write(path, "Intro\n\n## Tasks\n- [ ] Temp\n").unwrap();
    cfg.reassess_pending().unwrap();
    let refreshed = cfg.status(&id).unwrap();
    assert_eq!(refreshed.preview_version, 2);
    cfg.review_inner(&id, |_, _| Ok(true), true, |_| Ok(()))
        .unwrap();
    let mut record = cfg.lookup(&id).unwrap();
    record.receipt.transfer = Some(Transfer::Verified { at: 123 });
    cfg.save(&record).unwrap();
    let changes = page(&cfg, Some(&cursor));
    assert_eq!(
        statuses(&changes),
        [
            State::Rebased,
            State::AwaitingApproval,
            State::Saving,
            State::Publishing,
            State::Published,
            State::Verified
        ]
    );
    assert!(changes.changes.iter().all(|c| c.rebased
        && c.preview_version == 2
        && c.client_reference.as_deref() == Some("workflow")));
}
