use jiff::Timestamp;
use obsidian_sync::StatusReader;
use serde_json::{Value, json};
use std::fs;

fn snapshot() -> Value {
    json!({
        "version": 1, "vault": "Example", "source": "headless",
        "state": "synced", "observed_at": Timestamp::now().to_string(),
        "last_success_at": null
    })
}

#[test]
fn reports_only_valid_recent_observations_for_the_requested_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("status");
    let path = folder.join("Example.json");
    assert_eq!(
        StatusReader::open(&folder)
            .unwrap()
            .observe("Example")
            .state,
        "unconfigured"
    );
    fs::create_dir(&folder).unwrap();
    let reader = StatusReader::open(&folder).unwrap();
    assert_eq!(reader.observe("Example").state, "unconfigured");
    let mut report = snapshot();
    report["last_success_at"] = report["observed_at"].clone();
    fs::write(&path, report.to_string()).unwrap();
    let good = reader.observe("Example");
    assert_eq!(good.state, "synced");
    assert_eq!(good.source, Some("headless"));
    assert_eq!(good.observed_at, good.last_success_at);
    assert_eq!(reader.observe("Other").state, "unconfigured");
    let mut old = snapshot();
    old["observed_at"] = json!("2020-01-01T00:00:00Z");
    fs::write(&path, old.to_string()).unwrap();
    let expired = reader.observe("Example");
    assert_eq!(expired.state, "stale");
    assert!(expired.observed_at.is_some());
    assert!(expired.last_success_at.is_none());
}

#[test]
fn only_a_recent_confirmed_headless_export_can_be_served() {
    let tmp = tempfile::tempdir().unwrap();
    let reader = StatusReader::open(tmp.path()).unwrap();
    let revision = "a".repeat(64);
    let mut good = snapshot();
    good["last_success_at"] = good["observed_at"].clone();
    good["export_revision"] = json!(revision);
    let observe = |report: &Value| {
        fs::write(tmp.path().join("Example.json"), report.to_string()).unwrap();
        reader.observe("Example").export_revision
    };
    assert_eq!(observe(&good).as_ref(), Some(&revision));
    good["state"] = json!("syncing");
    assert_eq!(observe(&good).as_ref(), Some(&revision));
    for (key, value) in [
        ("source", json!("desktop")),
        ("state", json!("offline")),
        ("state", json!("paused")),
        ("state", json!("error")),
        ("state", json!("unknown")),
        ("last_success_at", Value::Null),
        ("last_success_at", json!("2020-01-01T00:00:00Z")),
        ("export_revision", Value::Null),
        ("export_revision", json!("x".repeat(64))),
    ] {
        let mut report = good.clone();
        report[key] = value;
        assert!(observe(&report).is_none(), "{key}");
    }
}

#[test]
fn rejects_unsafe_or_ambiguous_reports_without_echoing_their_values() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Example.json");
    let reader = StatusReader::open(tmp.path()).unwrap();
    for (key, value) in [
        ("version", json!(2)),
        ("vault", json!("Another")),
        ("source", json!("unknown-client")),
        ("state", json!("private error message")),
        ("observed_at", json!("2099-01-01T00:00:00Z")),
        ("last_success_at", json!("2099-01-01T00:00:00Z")),
        ("remote_id", json!("sensitive")),
    ] {
        let mut report = snapshot();
        report[key] = value;
        fs::write(&path, report.to_string()).unwrap();
        let observed = reader.observe("Example");
        assert_eq!(observed.state, "unknown", "{key}");
        assert!(observed.source.is_none() && observed.observed_at.is_none());
    }
    for bytes in [
        "{".to_owned(),
        format!("{}{}", snapshot(), " ".repeat(4096)),
    ] {
        fs::write(&path, bytes).unwrap();
        assert_eq!(reader.observe("Example").state, "unknown");
    }
    assert_eq!(reader.observe("../Example").state, "unknown");
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_status_directories_and_files() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("status");
    fs::create_dir(&root).unwrap();
    fs::write(tmp.path().join("outside"), snapshot().to_string()).unwrap();
    symlink("../outside", root.join("Example.json")).unwrap();
    symlink("status", tmp.path().join("alias")).unwrap();
    assert!(StatusReader::open(&tmp.path().join("alias")).is_err());
    assert_eq!(
        StatusReader::open(&root).unwrap().observe("Example").state,
        "unknown"
    );
}

#[test]
fn refuses_special_names_and_hard_linked_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let reader = StatusReader::open(tmp.path()).unwrap();
    for vault in ["CON", "Logs.", "Lpt1", "x:stream", "OBSIDI~1", "A\tB"] {
        assert_eq!(reader.observe(vault).state, "unknown");
    }
    let report = tmp.path().join("Original");
    fs::write(&report, snapshot().to_string()).unwrap();
    fs::hard_link(report, tmp.path().join("Example.json")).unwrap();
    assert_eq!(reader.observe("Example").state, "unknown");
}
