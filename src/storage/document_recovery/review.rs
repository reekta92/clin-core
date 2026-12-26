//! Review one record at a time; never keep a lease across a user decision.
use super::{Record, Storage};
use crate::{
    notes,
    operation::{ErrorCode, OperationError},
    storage::documents::source_revision,
};
use anyhow::{Result, ensure};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewStatus {
    Ready,
    Published,
    Conflict,
    Editor,
    Unsupported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Apply,
    Cleanup,
    Discard,
}

pub struct DraftReview {
    pub count: usize,
    path: PathBuf,
    version: String,
    id: String,
    disk: Option<String>,
    local: String,
    title: Option<String>,
    status: ReviewStatus,
}

impl DraftReview {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn status(&self) -> ReviewStatus {
        self.status
    }
    pub fn disk(&self) -> Option<&str> {
        self.disk.as_deref()
    }
    pub fn local(&self) -> &str {
        &self.local
    }
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
}

fn identity(path: &Path) -> Option<uuid::Uuid> {
    let name = path.file_name()?.to_str()?;
    let id = uuid::Uuid::parse_str(name.strip_prefix("draft-")?.strip_suffix(".bin")?).ok()?;
    (name == format!("draft-{id}.bin")).then_some(id)
}

impl Storage {
    pub fn review_draft(&self, index: usize) -> Result<Option<DraftReview>> {
        let _lease = self.recovery_guard(true)?;
        let paths = self.document_recovery_records()?;
        let Some(path) = paths.get(index) else {
            return Ok(None);
        };
        let mut review = self
            .inspect_record(path, &paths)
            .unwrap_or_else(|_| DraftReview {
                count: 0,
                path: path.clone(),
                version: String::new(),
                id: String::new(),
                disk: None,
                local: String::new(),
                title: None,
                status: ReviewStatus::Unsupported,
            });
        review.count = paths.len();
        Ok(Some(review))
    }

    fn inspect_record(&self, path: &Path, paths: &[PathBuf]) -> Result<DraftReview> {
        ensure!(
            path.parent() == Some(self.document_recovery_dir(false)?.as_path())
                && identity(path).is_some(),
            "Not an existing draft"
        );
        let (record, bytes) = self.decode_record(path)?;
        let (id, before, local, title) = match record {
            Record::Draft((id, before, after)) => (id, before, after, None),
            Record::Editor(editor) if editor.before.is_some() && editor.input.is_none() => (
                editor.id,
                editor.before.expect("existing editor draft"),
                editor.body,
                Some(editor.title),
            ),
            _ => anyhow::bail!("Requires maintenance or terminal repair"),
        };
        self.direct_note(&id)?;
        let disk = match self.load_document(&id) {
            Ok(snapshot) => Some(snapshot.source().to_owned()),
            Err(error) if crate::operation::error_code(&error) == ErrorCode::NotFound => None,
            Err(error) => return Err(error),
        };
        let status = if title.is_some() {
            ReviewStatus::Editor
        } else if disk.as_ref() == Some(&local) {
            ReviewStatus::Published
        } else if disk.as_ref() == Some(&before)
            && paths.iter().all(|p| identity(p).is_some())
            && local.len() <= 16 * 1024 * 1024
            && notes::validate_source(self, &local).is_ok()
        {
            ReviewStatus::Ready
        } else {
            ReviewStatus::Conflict
        };
        Ok(DraftReview {
            count: paths.len(),
            path: path.into(),
            version: source_revision(&bytes),
            id,
            disk,
            local,
            title,
            status,
        })
    }

    pub fn resolve_draft(&self, review: &DraftReview, decision: Decision) -> Result<()> {
        let _lease = self.recovery_guard(true)?;
        let _writer = self.write_guard()?;
        let paths = self.document_recovery_records()?;
        let stale = || {
            OperationError::new(
                ErrorCode::StaleRevision,
                "Recovery or saved file changed; review again.",
            )
        };
        ensure!(paths.contains(&review.path), stale());
        let current = self.inspect_record(&review.path, &paths)?;
        ensure!(
            current.version == review.version
                && current.disk == review.disk
                && current.status == review.status,
            stale()
        );
        match (decision, current.status) {
            (Decision::Apply, ReviewStatus::Ready) => {
                let snapshot = self.load_document(&current.id)?;
                ensure!(Some(snapshot.source()) == current.disk(), stale());
                self.save_at_locked(self.direct_note(&current.id)?, &snapshot, current.local())?;
            }
            (Decision::Cleanup, ReviewStatus::Published) => {
                #[cfg(unix)]
                std::fs::File::open(
                    self.document_path(&current.id)?
                        .parent()
                        .expect("public note"),
                )?
                .sync_all()?;
            }
            (Decision::Discard, ReviewStatus::Ready | ReviewStatus::Conflict) => {}
            _ => anyhow::bail!("This recovery action is unavailable"),
        }
        self.remove_document_record(&review.path)
    }
}
