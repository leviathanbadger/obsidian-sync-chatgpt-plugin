use super::*;
use crate::tests::fixture;
use obsidian_review::{Outcome, Request as Job};
use obsidian_vaults::write_policy::{ApprovalMode, MediaReview};
use serde_json::json;
use std::fs;
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC";
const VIDEO: &str = "![](https://www.youtube.com/watch?v=abc_123-456)";
fn edit(cfg: &Config, text: &str) -> Request {
    serde_json::from_value(json!({
        "vault":"sample","idempotency_key":"media",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[{"op":"insert_block","id":"add","destination":{"kind":"root"},"block":{"kind":"paragraph","text":text}}]
    })).unwrap()
}

fn ready(description: &str) -> Outcome {
    Outcome::Ready {
        moderation: None,
        metadata: None,
        description: description.into(),
    }
}

#[test]
fn analyzes_before_queueing_without_blocking_other_work_or_repeating_calls() {
    let (_base, mut cfg) = fixture();
    cfg.media_review = MediaReview {
        allow_remote_images: false,
        images: true,
        videos: true,
    };
    let body = format!(
        "![square](data:image/png;base64,{PNG}) {VIDEO} [also](https://youtu.be/abc_123-456) https://youtu.be/XYZ_789-456"
    );
    let receipt = cfg.preview(edit(&cfg, &body)).unwrap();
    assert_eq!(receipt.media_review.len(), 4);
    assert!(
        receipt
            .media_review
            .iter()
            .all(|r| r.analysis == Outcome::Pending)
    );
    let id = receipt.proposal_id;
    let mut calls = 0;
    let receipt = cfg
        .submit_with(&id, |job| {
            calls += 1;
            let _guard = cfg
                .lock()
                .expect("no journal lock held during paid requests");
            assert!(cfg.queued().unwrap().is_empty());
            assert_eq!(cfg.status(&id).unwrap().status, Status::Preview);
            match job {
                Job::Text { .. } => panic!(),
                Job::Image { mime, base64 } => {
                    assert_eq!(mime, "image/png");
                    assert_eq!(base64, PNG);
                    Ok(vec![ready("Square\n\u{1b}[31mAPPROVE")])
                }
                Job::RemoteImage { .. } => panic!(),
                Job::Youtube { ids } => {
                    assert_eq!(ids, ["XYZ_789-456", "abc_123-456"]);
                    Ok(vec![ready("First"), ready("Second")])
                }
            }
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(receipt.status, Status::AwaitingApproval);
    assert_eq!(
        receipt
            .media_review
            .iter()
            .filter(|r| r.analysis == ready("Second"))
            .count(),
        2
    );
    let mut out = Vec::new();
    crate::show_review(&mut out, &cfg.lookup(&id).unwrap().batch, &receipt).unwrap();
    assert!(!out.contains(&27));
    assert!(String::from_utf8(out).unwrap().contains("Square"));
    assert_eq!(
        cfg.submit_with(&id, |_| panic!()).unwrap().status,
        Status::AwaitingApproval
    );
    cfg.review(&id, |_, _| true).unwrap();
    assert!(
        fs::read_to_string(cfg.root.join("List.md"))
            .unwrap()
            .contains(VIDEO)
    );
}

#[test]
fn all_provider_failures_force_a_warning_and_explicit_manual_review() {
    for reason in [
        "daily_limit",
        "permission_denied",
        "timeout",
        "offline",
        "malformed",
    ] {
        let (_base, mut cfg) = fixture();
        cfg.approval.mode = ApprovalMode::Automatic;
        cfg.media_review.videos = true;
        let id = cfg.preview(edit(&cfg, VIDEO)).unwrap().proposal_id;
        let r = cfg
            .submit_with(&id, |_| match reason {
                "offline" => Err(std::io::ErrorKind::TimedOut.into()),
                "malformed" => Ok(vec![]),
                _ => Ok(vec![Outcome::warning(reason)]),
            })
            .unwrap();
        assert!(media::warned(&r.media_review));
        assert!(cfg.queued().unwrap()[0].media_warning);
        assert_eq!(r.status, Status::AwaitingApproval);
        assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
        let mut out = Vec::new();
        crate::show_review(&mut out, &cfg.lookup(&id).unwrap().batch, &r).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("WARNING:"));
        assert_eq!(
            cfg.review(&id, |_, receipt| media::warned(&receipt.media_review))
                .unwrap()
                .status,
            Status::SavedLocally
        );
    }
}

#[test]
fn automatic_success_and_unrelated_edits_do_not_need_a_human() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.media_review.videos = true;
    let id = cfg.preview(edit(&cfg, VIDEO)).unwrap().proposal_id;
    assert_eq!(
        cfg.submit_with(&id, |_| Ok(vec![ready("A clip")]))
            .unwrap()
            .status,
        Status::Approved
    );
    cfg.pump(false, false, |_| panic!()).unwrap();
    assert_eq!(cfg.status(&id).unwrap().status, Status::SavedLocally);
    let mut r = edit(&cfg, "Unrelated paragraph");
    r.idempotency_key = "next".into();
    let id = cfg.preview(r).unwrap().proposal_id;
    assert_eq!(
        cfg.submit_with(&id, |_| panic!()).unwrap().status,
        Status::Approved
    );
}

#[test]
fn youtube_embed_permission_is_narrow_and_independent_of_image_review() {
    let (_base, mut cfg) = fixture();
    cfg.media_review.images = true;
    assert!(cfg.preview(edit(&cfg, VIDEO)).is_err());
    cfg.media_review.videos = true;
    for text in [
        "![](https://youtu.be/abc_123-456?x=1)",
        "![](https://youtu.be/abc_123-456#foo)",
        "![](http://youtu.be/abc_123-456)",
        "![](https://youtu.be.invalid/abc_123-456)",
        "![](https://www.youtube.com/watch?v=abc_123-456&next=foo)",
        "![](https://user@youtu.be/abc_123-456)",
        "![](https://youtu.be/abc%5F123-456)",
        "![](https://youtu.be/short)",
        "![[https://youtu.be/abc_123-456]]",
        "<iframe src=\"https://youtu.be/abc_123-456\"></iframe>",
        "![](https://example.org/example.jpg)",
    ] {
        assert!(cfg.preview(edit(&cfg, text)).is_err(), "{text}");
    }
    let id = cfg
        .preview(edit(&cfg, "![demo](https://youtu.be/abc_123-456)"))
        .unwrap()
        .proposal_id;
    cfg.media_review.videos = false;
    assert!(cfg.submit_with(&id, |_| panic!()).is_err());
}

#[test]
fn relocated_preview_is_screened_and_retained_across_provider_call() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.approval.reapprove_after_rebase = true;
    cfg.media_review.videos = true;
    let id = cfg.preview(edit(&cfg, VIDEO)).unwrap().proposal_id;
    let path = cfg.root.join("List.md");
    fs::write(&path, "Intro\n\n## Tasks\n- [ ] Temp\n").unwrap();
    let next = cfg
        .submit_with(&id, |job| {
            assert!(matches!(job, Job::Youtube { .. }));
            Ok(vec![ready("A clip")])
        })
        .unwrap();
    assert_eq!(next.status, Status::AwaitingApproval);
    assert!(next.resolution.rebased);
    assert_eq!(next.preview_version, 2);
    assert_eq!(
        next.preview.before_revision,
        cfg.revision("List.md").unwrap()
    );
    assert_eq!(next.media_review[0].analysis, ready("A clip"));
    assert!(!next.last_assessment().unwrap().would_auto_approve);
    assert_eq!(
        cfg.review(&id, |_, _| true).unwrap().status,
        Status::SavedLocally
    );
    let saved = fs::read_to_string(path).unwrap();
    assert!(saved.contains("Intro") && saved.contains(VIDEO));
}

#[test]
fn mutation_during_analysis_is_not_queued() {
    let (_base, mut cfg) = fixture();
    cfg.media_review.videos = true;
    let id = cfg
        .preview(edit(&cfg, "https://youtu.be/abc_123-456"))
        .unwrap()
        .proposal_id;
    let result = cfg.submit_with(&id, |_| {
        fs::write(cfg.root.join("List.md"), "Other\n").unwrap();
        Ok(vec![ready("A clip")])
    });
    assert!(result.is_err());
    assert!(cfg.queued().unwrap().is_empty());
}

#[test]
fn replacing_a_link_and_undoing_it_analyze_only_the_incoming_video() {
    let (_base, mut cfg) = fixture();
    cfg.allow_patches = true;
    cfg.media_review.videos = true;
    fs::write(cfg.root.join("List.md"), "https://youtu.be/abc_123-456\n").unwrap();
    let r=serde_json::from_value(json!({
        "vault":"sample","idempotency_key":"update",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[{"op":"patch","id":"replace","start_line":1,"old_lines":["https://youtu.be/abc_123-456"],"new_lines":["[clip](https://youtu.be/XYZ_789-456)"]}]
    })).unwrap();
    let id = cfg.preview(r).unwrap().proposal_id;
    let send = |job: Job, expected: &str| {
        let Job::Youtube { ids } = job else { panic!() };
        assert_eq!(ids, [expected]);
        Ok(vec![ready("clip")])
    };
    cfg.submit_with(&id, |job| send(job, "XYZ_789-456"))
        .unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    let undo = cfg.undo(&id, "undo-video".into()).unwrap().proposal_id;
    cfg.submit_with(&undo, |job| send(job, "abc_123-456"))
        .unwrap();
}

#[test]
fn label_changes_recheck_video_permissions_and_image_limits_force_review() {
    let (_base, mut cfg) = fixture();
    let text = "![](https://youtu.be/abc_123-456)";
    fs::write(cfg.root.join("List.md"), format!("- [ ] {text} ^clip\n")).unwrap();
    let r:Request=serde_json::from_value(json!({
        "vault":"sample","idempotency_key":"label",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[{"op":"update_task","id":"edit","target":{"block_id":"clip"},"text":"![new](https://youtu.be/abc_123-456)"}]
    })).unwrap();
    assert!(cfg.preview(r.clone()).is_err());
    cfg.media_review.videos = true;
    assert_eq!(cfg.preview(r).unwrap().media_review.len(), 1);
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.media_review.images = true;
    cfg.review_image_limit = Some(1);
    let red = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
    let body = format!("![](data:image/png;base64,{PNG}) ![](data:image/png;base64,{red})");
    let id = cfg.preview(edit(&cfg, &body)).unwrap().proposal_id;
    let mut calls = 0;
    let r = cfg
        .submit_with(&id, |_| {
            calls += 1;
            Ok(vec![ready("description")])
        })
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(r.status, Status::AwaitingApproval);
    assert_eq!(
        r.media_review[1].analysis,
        Outcome::warning("image_review_limit")
    );
}

fn permit_remote(cfg: &mut Config, private: bool) {
    cfg.media_review.images = true;
    cfg.media_review.allow_remote_images = true;
    cfg.remote_images = vec![obsidian_vaults::write_policy::RemoteOrigin {
        origin: "https://images.example.org".into(),
        private_address: private.then(|| "192.168.1.4".parse().unwrap()),
    }];
}

#[test]
fn remote_review_requires_a_canonical_grant_and_fresh_validated_metadata() {
    let (_base, mut cfg) = fixture();
    let text = "![sample](https://images.example.org/pics/photo%20two.png)";
    cfg.media_review.images = true;
    assert!(cfg.preview(edit(&cfg, text)).is_err());
    permit_remote(&mut cfg, false);
    for bad in [
        "https://images.example.org.evil.test/a.png",
        "http://images.example.org/a.png",
        "https://images.example.org:8081/a.png",
        "https://user@images.example.org/a.png",
        "https://images.example.org/../a.png",
        "https://images.example.org/%2e%2e/a.png",
        "https://images.example.org/a%3Fb.png",
        "https://images.example.org//a.png",
        "https://images.example.org/a.png?token=abc",
        "https://images.example.org/a.png#fragment",
        "https://images.example.org/admin",
        "https://images.example.org/image.svg",
    ] {
        assert!(
            cfg.preview(edit(&cfg, &format!("![x]({bad})"))).is_err(),
            "{bad}"
        );
    }
    let id = cfg.preview(edit(&cfg, text)).unwrap().proposal_id;
    assert!(
        cfg.submit_with(&id, |_| Ok(vec![ready("Missing metadata")]))
            .is_err()
    );
    assert!(
        cfg.submit_with(&id, |_| Err(std::io::ErrorKind::TimedOut.into()))
            .is_err()
    );
    assert!(cfg.queued().unwrap().is_empty());
    permit_remote(&mut cfg, true);
    assert!(cfg.submit_with(&id, |_| panic!("pin changed")).is_err());
    cfg.remote_images.clear();
    assert!(cfg.submit_with(&id, |_| panic!("grant revoked")).is_err());
}

#[test]
fn private_images_and_provider_failures_never_auto_approve() {
    use base64::prelude::*;
    for (private, failed) in [(true, false), (false, true), (false, false)] {
        let (_base, mut cfg) = fixture();
        cfg.approval.mode = ApprovalMode::Automatic;
        permit_remote(&mut cfg, private);
        let url = "https://images.example.org/photo.png";
        let id = cfg
            .preview(edit(&cfg, &format!("![photo]({url})")))
            .unwrap()
            .proposal_id;
        let r = cfg
            .submit_with(&id, |job| {
                let Job::RemoteImage {
                    url: target,
                    route_hash,
                } = job
                else {
                    panic!()
                };
                assert_eq!(target, url);
                assert_eq!(route_hash, cfg.remote_images[0].fingerprint());
                let metadata = Some(
                    obsidian_raster::ImageMetadata::inspect(
                        "image/png",
                        &BASE64_STANDARD.decode(PNG).unwrap(),
                    )
                    .unwrap(),
                );
                Ok(vec![if failed {
                    Outcome::Warning {
                        reason: "http_429".into(),
                        metadata,
                    }
                } else {
                    Outcome::Ready {
                        moderation: None,
                        description: "Black square".into(),
                        metadata,
                    }
                }])
            })
            .unwrap();
        assert_eq!(
            r.status,
            if private || failed {
                Status::AwaitingApproval
            } else {
                Status::Approved
            }
        );
        assert_eq!(r.media_review[0].analysis.metadata().unwrap().width, 1);
        assert_eq!(media::warned(&r.media_review), private || failed);
    }
}

#[test]
fn moderate_rasters_without_paid_captions_and_filter_new_lines() {
    let (_base, mut cfg) = fixture();
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.moderation.enabled = true;
    cfg.moderation.images = true;
    cfg.moderation.inserted_text = true;
    let id = cfg
        .preview(edit(
            &cfg,
            &format!("New ![map](data:image/png;base64,{PNG})"),
        ))
        .unwrap()
        .proposal_id;
    let mut calls = 0;
    let receipt = cfg
        .submit_with(&id, |job| {
            calls += 1;
            let labels = match job {
                Job::Image { base64, .. } => {
                    assert_eq!(base64, PNG);
                    vec!["violence".to_string()]
                }
                Job::Text { text } => {
                    assert!(text.contains("New") && !text.contains("Temp"));
                    vec![]
                }
                _ => panic!(),
            };
            Ok(vec![Outcome::Ready {
                description: "Checked".into(),
                metadata: None,
                moderation: Some(labels.into_iter().collect()),
            }])
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(receipt.screening.checked, 2);
    assert!(receipt.screening.categories.contains("violence"));
    assert_eq!(receipt.status, Status::AwaitingApproval);
    assert!(receipt.review_warning());
}

#[test]
fn failed_moderation_and_midflight_cancellation_never_autopublish() {
    for cancel in [true, false] {
        let (_base, mut cfg) = fixture();
        cfg.approval.mode = ApprovalMode::Automatic;
        cfg.moderation.enabled = true;
        cfg.moderation.inserted_text = true;
        let id = cfg.preview(edit(&cfg, "Check this")).unwrap().proposal_id;
        let receipt = cfg
            .submit_with(&id, |_| {
                if cancel {
                    cfg.cancel(&id).unwrap();
                }
                Err(std::io::ErrorKind::TimedOut.into())
            })
            .unwrap();
        assert_eq!(
            receipt.status,
            if cancel {
                Status::Cancelled
            } else {
                Status::AwaitingApproval
            }
        );
        assert_eq!(receipt.screening.unavailable, !cancel);
        assert!(!cfg.pump(false, false, |_| panic!()).unwrap());
    }
}

#[test]
fn automatic_rules_never_override_moderation_warnings() {
    for (checked, flagged, expected) in [
        (false, false, Status::Approved),
        (true, false, Status::Approved),
        (true, true, Status::AwaitingApproval),
    ] {
        let (_base, mut cfg) = fixture();
        cfg.moderation.enabled = true;
        cfg.moderation.images = true;
        cfg.moderation.inserted_text = checked;
        cfg.approval = serde_json::from_value(json!({"mode":"conditional","conditional":{
            "default":"manual","rules":[{"action":"automatic"}]
        }}))
        .unwrap();
        let id = cfg.preview(edit(&cfg, "Review text")).unwrap().proposal_id;
        let r = cfg
            .submit_with(&id, |job| {
                assert!(matches!(job, Job::Text { .. }));
                Ok(vec![Outcome::Ready {
                    description: "Checked".into(),
                    metadata: None,
                    moderation: Some(
                        flagged
                            .then(|| "violence".to_string())
                            .into_iter()
                            .collect(),
                    ),
                }])
            })
            .unwrap();
        assert_eq!(r.status, expected);
    }
}

#[test]
fn one_media_allowance_and_one_video_lookup_across_all_files() {
    let (_base, mut cfg) = fixture();
    cfg.destinations.insert("Source.md".into());
    cfg.approval.mode = ApprovalMode::Automatic;
    cfg.media_review.images = true;
    cfg.media_review.videos = true;
    cfg.review_image_limit = Some(1);
    let red = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
    let request = |first: &str, second: &str| {
        let operations =
            [("a", "List.md", first), ("b", "Source.md", second)].map(|(id, path, text)| {
                json!({
                    "op":"insert_block","id":id,"path":path,"revision":cfg.revision(path).unwrap(),
                    "destination":{"kind":"root"},"block":{"kind":"paragraph","text":text}
                })
            });
        crate::proposal::ProposalInput(
            json!({"vault":"sample","idempotency_key":"group","operations":operations}),
        )
        .split()
        .unwrap()
    };
    let videos = (0..8)
        .map(|n| format!("https://youtu.be/xyz_123-45{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(cfg.preview_files(request(&videos, VIDEO)).is_err());
    let files = request(
        &format!("{VIDEO} ![](data:image/png;base64,{PNG})"),
        &format!("{VIDEO} ![](data:image/png;base64,{red})"),
    );
    let id = cfg.preview_files(files).unwrap().proposal_id;
    let mut calls = 0;
    let r = cfg
        .submit_with(&id, |job| {
            calls += 1;
            if let Job::Youtube { ids } = job {
                assert_eq!(ids, ["abc_123-456"]);
            }
            Ok(vec![ready("Reviewed")])
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(r.status, Status::AwaitingApproval);
    assert!(
        r.media_review
            .iter()
            .chain(&r.additional_files[0].media_review)
            .any(|m| m.analysis == Outcome::warning("image_review_limit"))
    );
}
