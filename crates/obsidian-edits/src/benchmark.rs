//! Run explicitly with cargo test --release -p obsidian-edits --lib -- --ignored --nocapture
use super::*;
use crate::{
    metadata::Action,
    request::Request,
    snapshot::{InputPair, Snapshot},
};
use obsidian_markdown::{Structure, catalog::Kind};
use serde_json::json;
use std::{fmt::Write, hint::black_box, time::Instant};

fn sample(mut run: impl FnMut(), count: usize) -> u128 {
    run();
    let mut times = Vec::new();
    for _ in 0..count {
        let start = Instant::now();
        let mut n = 0;
        loop {
            run();
            n += 1;
            if start.elapsed().as_millis() >= 8 {
                break;
            }
        }
        times.push(start.elapsed().as_nanos() / n);
    }
    times.sort_unstable();
    times[count / 2]
}

fn note(kib: usize) -> String {
    let mut text = String::from("## Inbox\n");
    for i in 0..(kib * 1024 / 44) {
        writeln!(text, "- [ ] Review synthetic entry {i:05} #work/plan").unwrap();
    }
    text
}
pub(super) fn batch(text: &str, n: usize, case: &str) -> Batch {
    let operations = (0..n)
        .map(|i| {
            let id = format!("op{i}");
            match case {
                "append" => Operation::CreateTask {
                    id,
                    text: format!("New {i}"),
                    marker: None,
                    heading_line: Some(1),
                    section_ref: None,
                    parent_line: None,
                    parent_ref: None,
                    list_member_line: Some(2),
                    list_ref: None,
                    position: None,
                },
                "fields" => Operation::Metadata {
                    id,
                    action: Action::Set {
                        key: format!("field{i}"),
                        value: json!(i),
                    },
                },
                _ => Operation::UpdateTask {
                    id,
                    line: 2 + if case == "collide" { i / 2 } else { i },
                    text: None,
                    marker: Some('x'),
                    expected_marker: Some(' '),
                    position: None,
                },
            }
        })
        .collect();
    Batch {
        vault: "Example".into(),
        idempotency_key: "test".into(),
        failure_policy: Policy::BestEffort,
        destination: Note {
            path: "Plan.md".into(),
            revision: content_revision(text),
        },
        sources: BTreeMap::new(),
        operations,
    }
}

fn rebase(text: &str, n: usize, count: usize) -> u128 {
    let doc = Structure::parse(text);
    let revision = content_revision(text);
    let catalog = doc.catalog(text, "Example", "Plan.md", &revision);
    let operations=(0..n).map(|i|json!({"id":format!("op{i}"),"op":"update_task",
        "target":{"block_ref":catalog.reference(Kind::Task,i+2)},"expected_marker":" ","marker":"x"})).collect::<Vec<_>>();
    let raw = serde_json::to_string(
        &json!({"vault":"Example","idempotency_key":"test","operations":operations,
        "destination":{"path":"Plan.md","revision":revision}}),
    )
    .unwrap();
    let shifted = format!("Introduction\n\n{text}");
    let current = Structure::parse(&shifted);
    let mut times = Vec::new();
    for i in 0..=count {
        let pair = InputPair {
            original: Some(Snapshot::capture("Example", "Plan.md", text, &doc).unwrap()),
            current: Snapshot::capture("Example", "Plan.md", &shifted, &current).unwrap(),
        };
        let request: Request = serde_json::from_str(&raw).unwrap();
        let start = Instant::now();
        let (_, resolution) = request.compile(&pair, &BTreeMap::new()).unwrap();
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(resolution.locations.len(), n);
        assert_eq!(resolution.locations[n - 1].resolved_line, n + 3);
        if i > 0 {
            times.push(elapsed)
        }
    }
    times.sort_unstable();
    times[count / 2]
}

#[test]
#[ignore = "Synthetic offline edit benchmark. Use release mode."]
fn synthetic_edits() {
    let count = std::env::var("EDIT_SAMPLES").map_or(5, |s| s.parse().unwrap());
    assert!(count >= 3 && count % 2 == 1);
    println!("bench,bytes,operations,case,median_ns");
    for (kib, n) in [
        (4, 8),
        (4, 64),
        (32, 8),
        (32, 64),
        (192, 8),
        (192, 64),
        (32, 128),
        (32, 256),
        (32, 512),
    ] {
        let text = note(kib);
        let parsed = Input::parse(&text).unwrap();
        let emit = |case: &str, ns| println!("bench,{},{n},{case},{ns}", text.len());
        for case in ["markers", "collide", "append", "fields"] {
            if n > 64 && matches!(case, "fields" | "append") {
                continue;
            }
            let batch = batch(&text, n, case);
            if n <= 64 {
                batch.validate().unwrap()
            }
            if matches!(case, "markers" | "collide") {
                let expected = if case == "markers" { 0 } else { n };
                assert_eq!(batch.conflicts(&parsed).len(), expected);
                emit(
                    if expected == 0 {
                        "independent"
                    } else {
                        "pairs"
                    },
                    sample(
                        || {
                            black_box(batch.conflicts(black_box(&parsed)));
                        },
                        count,
                    ),
                );
            }
            if case == "collide" {
                continue;
            }
            let run = || {
                batch
                    .plan_validated::<true>(black_box(&text), &BTreeMap::new(), &[2, 3, 4, 5, 6])
                    .unwrap()
            };
            let (preview, after) = run();
            assert_eq!(preview.outcomes.len(), n);
            assert!(preview.outcomes.iter().all(|o| o.status == "planned"));
            assert_eq!(preview.after_revision, content_revision(&after));
            match case {
                "markers" => assert_eq!(after.matches("- [x]").count(), n),
                "append" => assert_eq!(after.matches("- [ ] New").count(), n),
                _ => assert_eq!(Structure::parse(&after).frontmatter.properties.len(), n),
            }
            emit(
                case,
                sample(
                    || {
                        black_box(run());
                    },
                    count,
                ),
            );
        }
        if n <= 64 {
            emit("rebase", rebase(&text, n, count))
        }
    }
}
