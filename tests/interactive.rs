use clin_core::config::ClinConfig;
use clin_core::notes::NoteEdit;
use clin_core::paths::AppPaths;
use clin_core::storage::{Storage, documents::DocumentSnapshot, drafts::DraftWorker};
use std::fs;

#[test]
fn profiles_and_recovery_stay_scoped_even_with_matching_note_ids() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let open = |name: &str| -> anyhow::Result<Storage> {
        let base = root.path().join(name);
        let paths = AppPaths::from_roots(
            base.join("config.toml"),
            base.join("legacy"),
            base.join("data"),
            base.join("cache"),
        )?;
        let mut warnings = Vec::new();
        let config = ClinConfig::load_profile(&paths, &mut warnings)?;
        let vault = base.join("vault");
        fs::create_dir_all(&vault)?;
        let storage = Storage::initialize(&config, vault, &paths, |_| false, &mut warnings)?;
        assert_eq!(storage.config_dir, base);
        assert!(warnings.is_empty(), "{warnings:?}");
        Ok(storage)
    };
    let a = open("a")?;
    let b = open("b")?;
    let baseline = a.create_document("same.md", "before")?;
    b.create_document("same.md", "independent")?;
    let worker = DraftWorker::spawn(a.clone())?;
    worker.submit(baseline, "working".into())?;
    worker.flush()?;
    assert!(a.saved_data_writer().is_err());
    assert_eq!(a.load_document("same.md")?.source(), "before");
    drop(worker);
    let reopened = open("a")?;
    assert_eq!(reopened.load_document("same.md")?.source(), "working");
    assert_eq!(b.load_document("same.md")?.source(), "independent");

    let baseline = reopened.load_document("same.md")?;
    let worker = DraftWorker::spawn(reopened.clone())?;
    worker.submit(baseline.clone(), "next".into())?;
    worker.flush()?;
    let mut edit = NoteEdit {
        baseline: &baseline,
        title: "Renamed title".into(),
        loaded_title: Some("same"),
        yaml: Some("custom: [".into()),
        body: "next".into(),
        property_pending: false,
    };
    assert!(edit.prepare(&reopened, 123).is_err());
    edit.yaml = Some("custom: true\n".into());
    edit.property_pending = true;
    assert!(edit.prepare(&reopened, 123).is_err());
    edit.property_pending = false;
    let prepared = edit.prepare(&reopened, 123)?;
    let saved = reopened.save_prepared_note(&baseline, &edit.title, &prepared)?;
    assert_eq!(reopened.load_document("same.md")?.source(), prepared);
    assert!(saved.source().contains("custom: true"));
    reopened.finish_draft(Some(&worker), &saved)?;
    assert!(!reopened.pending_document_recovery()?);
    assert_eq!(saved.id(), "same.md");
    reopened.create_document("empty.md", "")?;
    assert!(
        reopened
            .save_document(&DocumentSnapshot::new("empty.md".into()), "overwrite")
            .is_err()
    );
    assert_eq!(reopened.load_document("empty.md")?.source(), "");
    Ok(())
}
