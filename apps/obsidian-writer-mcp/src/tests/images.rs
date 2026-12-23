use super::*;
use base64::prelude::*;
const BLACK: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYGAAAAAEAAH2FzhVAAAAAElFTkSuQmCC";
const RED: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

fn paragraph(cfg: &Config, text: &str) -> Request {
    let page = blocks(cfg, "List.md");
    serde_json::from_value(json!({"vault":"sample","idempotency_key":"picture",
        "destination":{"path":"List.md","revision":page.revision},
        "operations":[{"op":"insert_block","id":"insert","destination":{"kind":"section","block_ref":page.blocks[0].block_ref},"block":{"kind":"paragraph","text":text}}]
    })).unwrap()
}

#[test]
fn verified_wiki_markdown_and_inline_images_survive_review_and_undo() {
    let (_base, cfg) = fixture();
    let note = cfg.root.join("List.md");
    let before = "## Tasks\n\n![original](https://example.org/existing.png)\n";
    fs::write(&note, before).unwrap();
    fs::create_dir(cfg.root.join("Assets")).unwrap();
    fs::write(
        cfg.root.join("Assets/Black square.png"),
        BASE64_STANDARD.decode(BLACK).unwrap(),
    )
    .unwrap();
    let body = format!(
        "A ![[Assets/Black square.png|120x80]] and ![B](Assets/Black%20square.png) and ![C](data:image/png;base64,{RED})"
    );
    let id = cfg.preview(paragraph(&cfg, &body)).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    let after = fs::read_to_string(&note).unwrap();
    assert!(after.contains(&body) && after.contains("https://example.org/existing.png"));
    let undo = cfg.undo(&id, "undo-picture".into()).unwrap().proposal_id;
    cfg.submit(&undo).unwrap();
    cfg.review(&undo, |_, _| true).unwrap();
    assert_eq!(fs::read_to_string(&note).unwrap(), before);
}

#[test]
fn blocked_embeds_never_reach_the_queue() {
    let (_base, mut cfg) = fixture();
    let bytes = BASE64_STANDARD.decode(BLACK).unwrap();
    for file in ["real.png", "wrong.jpg", "bad.svg"] {
        fs::write(cfg.root.join(file), &bytes).unwrap();
    }
    fs::write(cfg.root.join("fake.png"), b"<svg onload='bad()'/>").unwrap();
    for folder in ["Templates", "Private", "Nested"] {
        fs::create_dir(cfg.root.join(folder)).unwrap();
        fs::write(cfg.root.join(folder).join("real.png"), &bytes).unwrap();
    }
    fs::create_dir(cfg.root.join("Nested/.obsidian")).unwrap();
    cfg.exclusions.insert("Private/**".into());
    fs::hard_link(
        cfg.root.join("Private/real.png"),
        cfg.root.join("alias.png"),
    )
    .unwrap();
    for text in [
        "![[missing.png]]",
        "![[fake.png]]",
        "![[wrong.jpg]]",
        "![[bad.svg]]",
        "![[alias.png]]",
        "![[Nested/real.png]]",
        "![[Templates/real.png]]",
        "![[Private/real.png]]",
        "![[../real.png]]",
        "![[.obsidian/real.png]]",
        "![[//server/real.png]]",
        "![x](http://example.org/real.png)",
        "![x](https://example.org/change?x=real.png)",
        "![[https://example.org/real.png]]",
        "![x](file:///real.png)",
        "![x](//example.org/real.png)",
        "![x](https&#58;//example.org/real.png)",
        "![x](real.png?redirect=real.png)",
        "![x](%2e%2e/real.png)",
        "![x](%252e%252e/real.png)",
        "![[C:\\real.png]]",
        "![[note.md]]",
        "![x][ref]",
        "![[real.png|<img src=x>]]",
        "<img src='real.png'>",
        "![x](data:image/png;base64,AA==)",
        "![x](data:text/html;base64,AA==)",
        "![x](data:image/svg+xml;base64,AA==)",
        "![x](data:image/png;base64,not-valid)",
        "![[real.png]] <% example %>",
        "![[real.png]] ![x](https://example.org/real.png)",
        &format!("![x](data:image/jpeg;base64,{BLACK})"),
        &format!("![x](data:image/png;base64,{BLACK}{})", "A".repeat(16384)),
    ] {
        assert!(
            cfg.preview(paragraph(&cfg, text)).is_err(),
            "accepted {}",
            &text[..text.len().min(80)]
        );
    }
}

#[test]
fn replacing_a_valid_image_invalidates_pending_approval() {
    let (_base, cfg) = fixture();
    let path = cfg.root.join("image.png");
    fs::write(&path, BASE64_STANDARD.decode(BLACK).unwrap()).unwrap();
    let id = cfg
        .preview(paragraph(&cfg, "Photo ![[image.png]]"))
        .unwrap()
        .proposal_id;
    cfg.submit(&id).unwrap();
    fs::write(&path, BASE64_STANDARD.decode(RED).unwrap()).unwrap();
    assert!(cfg.review(&id, |_, _| true).is_err());
    assert_eq!(cfg.status(&id).unwrap().status, Status::Conflicted);
    assert!(
        !fs::read_to_string(cfg.root.join("List.md"))
            .unwrap()
            .contains("image.png")
    );
}

#[test]
fn tasks_and_exact_patches_check_assets_too() {
    let (_base, mut cfg) = fixture();
    cfg.allow_patches = true;
    let path = cfg.root.join("List.md");
    fs::write(&path, "## Tasks\n\nOriginal\n").unwrap();
    for op in [
        json!({"op":"create_task","id":"one","heading_line":1,"text":"Review ![[image.png]]"}),
        json!({"op":"patch","id":"one","start_line":3,"old_lines":["Original"],"new_lines":["Review ![A](image.png)"]}),
    ] {
        let batch:Batch=serde_json::from_value(json!({"vault":"sample","idempotency_key":"check",
            "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},"operations":[op]})).unwrap();
        let image = cfg.root.join("image.png");
        fs::write(&image, b"not an image").unwrap();
        assert!(cfg.plan(&batch).is_err());
        fs::write(&image, BASE64_STANDARD.decode(BLACK).unwrap()).unwrap();
        assert_eq!(cfg.plan(&batch).unwrap().image_digests.len(), 1);
    }
}

#[test]
fn image_limits_are_per_batch_and_the_text_limit_is_independent() {
    let (_base, cfg) = fixture();
    let mut markup = String::new();
    for i in 0..9 {
        let file = format!("image-{i}.png");
        fs::write(cfg.root.join(&file), BASE64_STANDARD.decode(BLACK).unwrap()).unwrap();
        markup += &format!("![[{file}]] ");
        if i == 7 {
            let mut r = paragraph(&cfg, &markup);
            r.idempotency_key = "eight".into();
            cfg.preview(r).unwrap();
        }
    }
    assert!(matches!(cfg.preview(paragraph(&cfg,&markup)),Err(e) if e.contains("eight")));
    assert!(
        cfg.preview(paragraph(
            &cfg,
            &format!("{} ![a](data:image/png;base64,{BLACK})", "x".repeat(4096))
        ))
        .is_err()
    );
}

#[test]
fn undo_cannot_restore_a_now_missing_image() {
    let (_base, mut cfg) = fixture();
    cfg.allow_patches = true;
    let note = cfg.root.join("List.md");
    let before = "![[image.png]]\n";
    fs::write(&note, before).unwrap();
    fs::write(
        cfg.root.join("image.png"),
        BASE64_STANDARD.decode(BLACK).unwrap(),
    )
    .unwrap();
    let req=serde_json::from_value(json!({"vault":"sample","idempotency_key":"replace",
        "destination":{"path":"List.md","revision":cfg.revision("List.md").unwrap()},
        "operations":[{"id":"edit","op":"patch","start_line":1,"old_lines":["![[image.png]]"],"new_lines":["Updated"]}]
    })).unwrap();
    let id = cfg.preview(req).unwrap().proposal_id;
    cfg.submit(&id).unwrap();
    cfg.review(&id, |_, _| true).unwrap();
    fs::rename(cfg.root.join("image.png"), cfg.root.join("elsewhere.png")).unwrap();
    assert!(matches!(cfg.undo(&id,"undo".into()),Err(e) if e.contains("raster image")));
    assert_eq!(fs::read_to_string(note).unwrap(), "Updated\n");
}

#[test]
fn relative_images_cannot_escape_the_vault() {
    let (_base, mut cfg) = fixture();
    fs::create_dir(cfg.root.join("Sub")).unwrap();
    fs::write(cfg.root.join("Sub/Test.md"), "## Tasks\n").unwrap();
    cfg.destinations.insert("Sub/Test.md".into());
    for file in ["Sub/local.png", "root.png"] {
        fs::write(cfg.root.join(file), BASE64_STANDARD.decode(RED).unwrap()).unwrap();
    }
    for (target, allowed) in [
        ("./local.png", true),
        ("local.png", true),
        ("../root.png", true),
        ("../../root.png", false),
    ] {
        let batch:Batch=serde_json::from_value(json!({"vault":"sample","idempotency_key":"relative",
            "destination":{"path":"Sub/Test.md","revision":cfg.revision("Sub/Test.md").unwrap()},
            "operations":[{"op":"create_task","id":"one","heading_line":1,"text":format!("Image ![view]({target})")}]})).unwrap();
        assert_eq!(cfg.plan(&batch).is_ok(), allowed, "{target}");
    }
}
