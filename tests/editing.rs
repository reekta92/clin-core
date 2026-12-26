use clin_core::{
    config::ClinConfig,
    notes::NoteEdit,
    operation::{ErrorCode, error_code},
    storage::{
        Storage,
        document_recovery::{Decision, ReviewStatus},
        drafts::DraftWorker,
    },
};
use std::fs;

fn fixture() -> anyhow::Result<(tempfile::TempDir, Storage)> {
    let dir = tempfile::tempdir()?;
    let storage = Storage::open_existing(
        &ClinConfig::default(),
        dir.path(),
        &dir.path().join("config.toml"),
    )?;
    fs::write(dir.path().join("same.md"), "original")?;
    Ok((dir, storage))
}

#[test]
fn editor_roundtrips_headers_and_empty_titles() -> anyhow::Result<()> {
    let (dir, storage) = fixture()?;
    for (id, source) in [
        ("untitled.txt", ""),
        (
            "bom.md",
            "\u{feff}---\r\n# retain\r\nunknown: true\r\n...\r\nno final newline",
        ),
        ("short.md", "---\ntitle: Old\n---"),
    ] {
        fs::write(dir.path().join(id), source)?;
        let base = storage.load_document(id)?;
        let note = storage.open_edit(id, &base.revision())?;
        let mut edit = NoteEdit {
            baseline: &base,
            title: note.title.as_str().into(),
            loaded_title: Some(&note.title),
            body: note.content.clone().into(),
            yaml: None,
            property_pending: false,
        };
        assert_eq!(edit.prepare(&storage, 42)?, source);
        for title in ["", "  ", "Named"] {
            edit.title = title.into();
            edit.body = "first\nsecond\n\n".into();
            let prepared = edit.prepare(&storage, 42)?;
            let (fm, body) = clin_core::frontmatter::parse(&prepared);
            assert_eq!(fm.title.as_deref(), Some(title));
            assert_eq!(body.replace("\r\n", "\n"), edit.body.as_ref());
            if id == "bom.md" {
                assert!(prepared.starts_with("\u{feff}---\r\n# retain\r\nunknown: true\r\n"));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn neither_preflight_nor_publication_follows_a_public_alias() -> anyhow::Result<()> {
    let (dir, storage) = fixture()?;
    let base = storage.load_document("same.md")?;
    storage.write_document_draft(&base, "draft")?;
    fs::rename(
        dir.path().join("same.md"),
        dir.path().join("destination.md"),
    )?;
    std::os::unix::fs::symlink("destination.md", dir.path().join("same.md"))?;
    assert!(storage.open_edit("same.md", &base.revision()).is_err());
    assert!(storage.publish_edit(&base, "replacement").is_err());
    assert_eq!(storage.recover_documents_explicit()?.len(), 1);
    assert!(storage.pending_document_recovery()?);
    assert_eq!(
        storage.load_document("destination.md")?.source(),
        "original"
    );
    Ok(())
}

#[test]
fn malformed_records_never_become_actions() -> anyhow::Result<()> {
    let (dir, storage) = fixture()?;
    let base = storage.load_document("same.md")?;
    storage.write_document_draft(&base, "new")?;
    let path = dir
        .path()
        .join(".clin/document-recovery-v2")
        .join("unknown.bin");
    fs::write(&path, "corrupt")?;
    let draft = storage.review_draft(0)?.expect("draft");
    assert_ne!(draft.status(), ReviewStatus::Ready);
    let unknown = storage.review_draft(1)?.expect("unsupported");
    assert_eq!(unknown.status(), ReviewStatus::Unsupported);
    assert!(storage.resolve_draft(&unknown, Decision::Discard).is_err());
    assert_eq!(fs::read(path)?, b"corrupt");
    assert!(storage.pending_document_recovery()?);
    Ok(())
}

#[test]
fn review_rechecks_record_and_disk_and_resolves_only_one_owner() -> anyhow::Result<()> {
    let (_dir, storage) = fixture()?;
    let a = storage.load_document("same.md")?;
    let b = storage.load_document("same.md")?;
    let worker = DraftWorker::for_edit(&storage)?;
    worker.submit(a.clone(), "first".into())?;
    worker.submit(b.clone(), "second".into())?;
    worker.flush()?;
    assert!(matches!(storage.review_draft(0), Err(e) if error_code(&e)==ErrorCode::Busy));
    drop(worker);
    assert!(DraftWorker::for_edit(&storage).is_err());
    let review = storage.review_draft(0)?.expect("draft");
    assert_eq!(review.count, 2);
    assert_eq!(review.status(), ReviewStatus::Ready);
    let owner = if review.local() == "first" { &a } else { &b };
    storage.write_document_draft(owner, "changed")?;
    assert!(storage.resolve_draft(&review, Decision::Discard).is_err());
    let review = storage.review_draft(0)?.expect("draft");
    storage.resolve_draft(&review, Decision::Apply)?;
    assert_eq!(storage.load_document("same.md")?.source(), "changed");
    let other = storage.review_draft(0)?.expect("draft");
    assert_eq!(other.count, 1);
    assert_eq!(other.status(), ReviewStatus::Conflict);
    assert!(storage.resolve_draft(&other, Decision::Apply).is_err());
    fs::write(storage.notes_dir.join("same.md"), "other")?;
    assert!(storage.resolve_draft(&other, Decision::Discard).is_err());
    storage.resolve_draft(&storage.review_draft(0)?.expect("draft"), Decision::Discard)?;
    assert!(!storage.pending_document_recovery()?);
    Ok(())
}

#[test]
fn late_input_uses_returned_baseline_and_retains_recovery_identity() -> anyhow::Result<()> {
    let (dir, storage) = fixture()?;
    let base = storage.load_document("same.md")?;
    let note = storage.open_edit("same.md", &base.revision())?;
    let worker = DraftWorker::for_edit(&storage)?;
    let prepare = |baseline, body: &str| {
        NoteEdit {
            baseline,
            title: note.title.as_str().into(),
            loaded_title: Some(&note.title),
            yaml: None,
            body: body.into(),
            property_pending: false,
        }
        .prepare(&storage, 42)
    };
    assert!(prepare(&base, "---\nsecret: value\n---\nbody").is_err());
    let seven = prepare(&base, "seven")?;
    worker.submit(base.clone(), seven.clone())?;
    worker.flush()?;
    let saved = storage.publish_edit(&base, &seven)?.snapshot;
    assert_eq!(saved.recovery_id(), base.recovery_id());
    let eight = prepare(&saved, "eight")?;
    worker.submit(saved.clone(), eight.clone())?;
    worker.flush()?;
    assert!(storage.publish_edit(&base, &eight).is_err());
    drop(worker);
    let review = storage.review_draft(0)?.expect("draft");
    assert_eq!(review.status(), ReviewStatus::Ready);
    assert_eq!(review.local(), "eight");
    assert_eq!(fs::read_to_string(dir.path().join("same.md"))?, "seven");
    let saved = storage.publish_edit(&saved, &eight)?.snapshot;
    assert!(storage.resolve_draft(&review, Decision::Apply).is_err());
    let review = storage.review_draft(0)?.expect("draft");
    assert_eq!(review.status(), ReviewStatus::Published);
    storage.resolve_draft(&review, Decision::Cleanup)?;
    assert!(!storage.pending_document_recovery()?);
    assert_eq!(saved.source(), "eight");
    Ok(())
}
