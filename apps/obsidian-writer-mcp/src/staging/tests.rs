use super::*;
use crate::tests::fixture;
use base64::prelude::*;
use serde_json::{Value, json};
use std::fs;

fn picture() -> Picture {
    let bytes=BASE64_STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC").unwrap();
    Picture::validated("image/png", bytes).unwrap()
}
fn key(item: &Staged) -> Key {
    Key {
        vault: "sample".into(),
        attachment_id: item.summary.attachment_id.clone(),
    }
}
fn page(cfg: &Config, cursor: Option<&str>, limit: usize) -> Value {
    serde_json::to_value(
        cfg.attachment_page(ChangeQuery {
            vault: cfg.vault.clone(),
            cursor: cursor.map(str::to_owned),
            limit: Some(limit),
        })
        .unwrap(),
    )
    .unwrap()
}
fn enable(cfg: &mut Config) {
    cfg.attachment_staging = true;
    cfg.media_review.images = true;
    cfg.moderation.enabled = true;
    cfg.moderation.images = true;
}
fn clean() -> Outcome {
    Outcome::Ready {
        description: "synthetic".into(),
        moderation: Some(Default::default()),
        metadata: Some(picture().metadata().unwrap()),
    }
}
fn age(cfg: &Config, seconds: u64) {
    let path = cfg.state.join("attachments/manifest.json");
    let mut db: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let record = &mut db["items"][0]["item"];
    for field in ["created_at_unix", "expires_at_unix"] {
        record[field] = (record[field].as_u64().unwrap() - seconds).into();
    }
    fs::write(path, db.to_string()).unwrap();
}

#[test]
fn source_requires_permission_and_exactly_one_input() {
    let (_tmp, mut cfg) = fixture();
    let url = "https://example.org/fixture";
    let file = json!({"file_id":"synthetic","download_url":url,"file_name":"../private"});
    let parse = |data| serde_json::from_value::<Stage>(data).unwrap().source(&cfg);
    assert!(parse(json!({"vault":"sample","url":url})).is_err());
    let before = cfg.policy();
    enable(&mut cfg);
    assert_eq!(before, cfg.policy());
    let parse = |data| serde_json::from_value::<Stage>(data).unwrap().source(&cfg);
    assert_eq!(parse(json!({"vault":"sample","file":file})).unwrap().0, url);
    for data in [
        json!({"vault":"sample"}),
        json!({"vault":"other","file":file}),
        json!({"vault":"sample","url":url,"file":file}),
        json!({"vault":"sample","url":url,"client_reference":"a/b"}),
    ] {
        assert!(parse(data).is_err());
    }
}

#[test]
fn dedup_and_discard_are_serialized_and_do_not_touch_notes() {
    let (_tmp, mut cfg) = fixture();
    enable(&mut cfg);
    let baseline = page(&cfg, None, 10);
    let (one, two) = std::thread::scope(|s| {
        let a = s.spawn(|| cfg.store_picture(&picture(), None).unwrap());
        let b = s.spawn(|| cfg.store_picture(&picture(), None).unwrap());
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(one.1, two.1);
    let item = one.0;
    assert_eq!(item.summary.attachment_id, two.0.summary.attachment_id);
    let id = &item.summary.attachment_id;
    let path = cfg.state.join("attachments").join(format!("{id}.blob"));
    assert_eq!(fs::read(&path).unwrap(), picture().bytes);
    assert!(
        cfg.staged(&Key {
            vault: "other".into(),
            attachment_id: id.clone()
        })
        .is_err()
    );
    assert!(
        cfg.discard_stage(Key {
            vault: "sample".into(),
            attachment_id: "../../List.md".into()
        })
        .is_err()
    );
    cfg.discard_stage(key(&item)).unwrap();
    assert!(!path.exists());
    assert!(cfg.finish_review(id, clean()).is_err());
    assert!(cfg.staged(&key(&item)).is_err());
    assert_eq!(fs::read_dir(&cfg.root).unwrap().count(), 2);
    let first = page(&cfg, baseline["next_cursor"].as_str(), 1);
    assert_eq!(first["changes"][0]["status"], "reviewing");
    assert_eq!(first["has_more"], true);
    let last = page(&cfg, first["next_cursor"].as_str(), 1);
    assert_eq!(last["changes"][0]["status"], "discarded");
    assert_eq!(last["has_more"], false);
}

#[test]
fn retention_is_bounded_and_expiry_wins_over_late_results() {
    let (_tmp, cfg) = fixture();
    let baseline = page(&cfg, None, 10);
    let (item, start) = cfg.store_picture(&picture(), None).unwrap();
    assert!(!start);
    assert!(item.summary.requires_human_review);
    let extend = |hours| {
        cfg.extend_stage(serde_json::from_value(json!({"vault":"sample","attachment_id":item.summary.attachment_id,"retention_hours":hours})).unwrap())
    };
    assert!(extend(169).is_err());
    for _ in 0..2 {
        assert_eq!(
            extend(48).unwrap().expires_at_unix,
            item.summary.created_at_unix + 2 * DAY
        );
    }
    age(&cfg, 2 * DAY - 1800);
    cfg.sweep_staging().unwrap();
    cfg.sweep_staging().unwrap();
    age(&cfg, 2000);
    assert!(extend(72).is_err());
    assert!(cfg.staged(&key(&item)).is_err());
    assert!(
        cfg.finish_review(&item.summary.attachment_id, clean())
            .is_err()
    );
    let changes = page(&cfg, baseline["next_cursor"].as_str(), 10);
    assert_eq!(
        changes["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["needs_review", "extended", "expiring", "expired"]
    );
    assert!(
        !fs::read_dir(cfg.state.join("attachments"))
            .unwrap()
            .any(|e| e
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "blob"))
    );
}

#[test]
fn review_requires_both_checks_and_no_flags_on_the_validated_image() {
    let (_tmp, mut cfg) = fixture();
    enable(&mut cfg);
    let (mut item, start) = cfg.store_picture(&picture(), None).unwrap();
    assert!(start);
    for outcome in [
        Outcome::Pending,
        Outcome::warning("daily_limit"),
        Outcome::Ready {
            description: "x".into(),
            metadata: Some(item.summary.metadata.clone()),
            moderation: Some(["flag".to_owned()].into()),
        },
        Outcome::Ready {
            description: "x".into(),
            metadata: None,
            moderation: Some(Default::default()),
        },
    ] {
        item.finish(outcome);
        assert!(item.summary.requires_human_review);
        assert_eq!(item.summary.status, Status::NeedsReview);
    }
    item.summary.analysis_enabled = false;
    item.finish(clean());
    assert!(item.summary.requires_human_review);
    age(&cfg, 700);
    cfg.finish_review(&item.summary.attachment_id, clean())
        .unwrap();
    let after = cfg.staged(&key(&item)).unwrap();
    assert!(matches!(after.review,Outcome::Warning{reason,..} if reason=="review_interrupted"));
    assert!(after.summary.requires_human_review);
}

#[tokio::test]
async fn provider_receives_bytes_only_and_review_survives_reopen() {
    let (_tmp, mut cfg) = fixture();
    enable(&mut cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    cfg.media_service = Some(media_client::Service {
        endpoint: format!("http://{}", listener.local_addr().unwrap()),
        profiles: [(cfg.vault.clone(), "example".into())].into(),
    });
    let screening = cfg.moderation.fingerprint();
    let analyze = move |axum::Json(body): axum::Json<Value>| async move {
        assert_eq!(body["profile"], "example");
        assert_eq!(body["moderate"], true);
        assert_eq!(
            body["input"],
            json!({"type": "image", "mime": "image/png", "base64": picture().base64()})
        );
        assert!(!body.to_string().contains("sensitive"));
        axum::Json(json!({
            "id": "00000000-0000-4000-8000-000000000001",
            "status": "ready",
            "result": {"description": "synthetic", "categories": [], "screening": screening}
        }))
    };
    let app = axum::Router::new().route("/v1/images/analyze", axum::routing::post(analyze));
    let worker = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let baseline = page(&cfg, None, 10);
    let request = serde_json::from_value(json!({
        "vault": "sample", "url": "https://example.org/a?key=sensitive", "client_reference": "stage-1"
    })).unwrap();
    let item = stage_with(cfg.clone(), request, |raw| {
        assert!(raw.ends_with("sensitive"));
        Ok(picture())
    })
    .await
    .unwrap();
    assert_eq!(item.summary.status, Status::Reviewing);
    let query = serde_json::from_value(
        json!({"vault":"sample","attachment_id":item.summary.attachment_id,"max_wait_seconds":4}),
    )
    .unwrap();
    let done = inspect(&cfg, query).await.unwrap();
    worker.abort();
    assert_eq!(done.review, clean());
    assert!(!done.summary.requires_human_review);
    let changes = page(&cfg, baseline["next_cursor"].as_str(), 10);
    assert_eq!(changes["changes"][1]["status"], "ready");
    assert!(!changes.to_string().contains("synthetic"));
    assert!(
        !fs::read_to_string(cfg.state.join("attachments/manifest.json"))
            .unwrap()
            .contains("sensitive")
    );
}

#[test]
fn quota_never_evicts_active_items_or_overwrites_the_cursor() {
    let (_tmp, cfg) = fixture();
    let list = || {
        cfg.staged_list(Vault {
            vault: cfg.vault.clone(),
        })
        .unwrap()
    };
    let png = picture();
    let count = list().max_count;
    let mut staged = vec![];
    for n in 0..count {
        let (item, _) = cfg.store_picture(&png, Some(n.to_string())).unwrap();
        staged.push(item);
    }
    let baseline = page(&cfg, None, 1);
    assert!(cfg.store_picture(&png, None).is_err());
    assert_eq!(page(&cfg, None, 1), baseline);
    let (same, start) = cfg.store_picture(&png, Some("0".into())).unwrap();
    assert!(!start);
    assert_eq!(same.summary.attachment_id, staged[0].summary.attachment_id);
    assert_eq!(list().bytes_used, count * png.bytes.len());
    cfg.discard_stage(key(&same)).unwrap();
    cfg.store_picture(&png, None).unwrap();
    assert_eq!(list().attachments.len(), count);
}

#[test]
fn no_work_after_a_local_rejection_and_no_cursor_crossover() {
    let (_tmp, mut cfg) = fixture();
    enable(&mut cfg);
    cfg.review_image_limit = Some(0);
    let (item, start) = cfg.store_picture(&picture(), None).unwrap();
    assert!(!start);
    assert_eq!(item.summary.status, Status::NeedsReview);
    let query = || ChangeQuery {
        vault: cfg.vault.clone(),
        cursor: None,
        limit: None,
    };
    let baseline = cfg.change_page(query()).unwrap();
    assert_eq!(
        cfg.attachment_page(ChangeQuery {
            cursor: Some(baseline.next_cursor),
            ..query()
        })
        .err(),
        Some(EXPIRED)
    );
}
