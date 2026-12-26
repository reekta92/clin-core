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
