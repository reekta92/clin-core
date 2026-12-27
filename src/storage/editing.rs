//! Existing public notes only. Hosts own timers and never hold a writer while waiting.
use super::{Note, Storage, documents::DocumentSnapshot};
use crate::{
    notes,
    operation::{ErrorCode, OperationError},
};
use anyhow::{Result, ensure};
use std::time::{Duration, Instant};

pub fn idle_deadline(change: Instant) -> Instant {
    change + Duration::from_secs(2)
}

pub fn retry_deadline(now: Instant, code: ErrorCode) -> Option<Instant> {
    (code == ErrorCode::Busy).then(|| now + Duration::from_secs(5))
}

pub struct Publication {
    pub snapshot: DocumentSnapshot,
    pub reconciled: bool,
}

impl Storage {
    pub(super) fn check_edit_recovery(&self) -> Result<()> {
        let _writer = self.write_guard()?;
        ensure!(
            !self.pending_document_recovery()?,
            OperationError::new(
                ErrorCode::RecoveryRequired,
                "Review pending recovery before editing."
            )
        );
        Ok(())
    }

    pub(crate) fn direct_note(&self, id: &str) -> Result<std::path::PathBuf> {
        let path = self.document_path(id)?;
        ensure!(
            notes::is_note(id) && path == self.notes_dir.canonicalize()?.join(id),
            OperationError::new(
                ErrorCode::Unsupported,
                "Only direct Markdown and text notes can be edited."
            )
        );
        Ok(path)
    }

    pub fn open_edit(&self, id: &str, revision: &str) -> Result<Note> {
        let metadata = self.direct_note(id)?.metadata()?;
        ensure!(
            metadata.is_file() && !metadata.permissions().readonly(),
            OperationError::new(ErrorCode::PermissionDenied, "Note is not a writable file.")
        );
        let note = self.load_note(id)?;
        let snapshot = note.baseline.as_ref().expect("loaded note has a baseline");
        snapshot.check_revision(revision)?;
        notes::validate_source(self, snapshot.source())?;
        let _lease = self.recovery_guard(false)?;
        self.check_edit_recovery()?;
        Ok(note)
    }

    /// Publish once. If rename succeeded but the directory sync failed, confirm the
    /// exact bytes and retry only the sync, under the same writer lock.
    pub fn publish_edit(&self, baseline: &DocumentSnapshot, prepared: &str) -> Result<Publication> {
        let _writer = self.write_guard()?;
        let path = self.direct_note(baseline.id())?;
        let result = self.save_at_locked(path, baseline, prepared);
        self.reconcile_edit(baseline, prepared, result)
    }

    pub(super) fn reconcile_edit(
        &self,
        baseline: &DocumentSnapshot,
        prepared: &str,
        result: Result<DocumentSnapshot>,
    ) -> Result<Publication> {
        match result {
            Ok(snapshot) => Ok(Publication {
                snapshot,
                reconciled: false,
            }),
            Err(error)
                if error.downcast_ref::<OperationError>().is_some_and(|e| {
                    e.code == ErrorCode::PartialCompletion && e.details["published"] == true
                }) =>
            {
                let current = match self.load_direct_document(baseline.id()) {
                    Ok(snapshot) => snapshot,
                    Err(_) => return Err(error),
                };
                ensure!(
                    current.source() == prepared,
                    OperationError::new(
                        ErrorCode::StaleRevision,
                        "Document changed after publication; review disk before continuing."
                    )
                );
                #[cfg(unix)]
                if self
                    .move_path(baseline.id())
                    .and_then(|path| {
                        let parent = path.parent().expect("validated note has a parent");
                        Ok(std::fs::File::open(parent)?.sync_all()?)
                    })
                    .is_err()
                {
                    return Err(error);
                }
                Ok(Publication {
                    snapshot: current.retain_recovery_id(baseline),
                    reconciled: true,
                })
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_busy_retries_and_not_before_five_seconds() {
        let now = Instant::now();
        assert_eq!(idle_deadline(now) - now, Duration::from_secs(2));
        assert_eq!(
            retry_deadline(now, ErrorCode::Busy),
            Some(now + Duration::from_secs(5))
        );
        for code in [
            ErrorCode::StaleRevision,
            ErrorCode::PermissionDenied,
            ErrorCode::PartialCompletion,
            ErrorCode::InvalidInput,
        ] {
            assert_eq!(retry_deadline(now, code), None);
        }
    }

    #[test]
    fn published_failure_adopts_only_verified_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let s = Storage::open_existing(
            &crate::config::ClinConfig::default(),
            dir.path(),
            &dir.path().join("config"),
        )?;
        let base = s.create_document("note.md", "before")?;
        let failure = || {
            let mut err = OperationError::new(ErrorCode::PartialCompletion, "sync");
            err.details = serde_json::json!({"published":true});
            Err(err.into())
        };
        s.save_document(&base, "after")?;
        let adopted = s.reconcile_edit(&base, "after", failure())?;
        assert!(adopted.reconciled);
        assert_eq!(adopted.snapshot.recovery_id(), base.recovery_id());
        assert_eq!(adopted.snapshot.source(), "after");
        assert!(s.reconcile_edit(&base, "different", failure()).is_err());
        Ok(())
    }
}
