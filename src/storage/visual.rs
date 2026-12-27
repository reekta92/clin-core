//! Direct public documents and Canvas file references. Hosts validate the format.
use super::{
    Storage,
    documents::{DocumentSnapshot, SavedDataWriter, read_bounded_text},
    editing::Publication,
};
use crate::operation::{ErrorCode, OperationError};
use anyhow::{Result, ensure};
use std::path::{Component, Path, PathBuf};

impl Storage {
    /// Public catalog documents only, never an in-vault alias.
    pub fn load_direct_document(&self, id: &str) -> Result<DocumentSnapshot> {
        ensure!(
            self.catalog_file_visible(id, false, &[]),
            OperationError::new(
                ErrorCode::InvalidInput,
                "Expected a visible public document"
            )
        );
        let source = read_bounded_text(&self.move_path(id)?, 16 * 1024 * 1024)?;
        Ok(DocumentSnapshot::loaded(id.to_owned(), source))
    }

    /// Resolve a file node relative to its board. Missing public files stay inert.
    pub fn canvas_reference(&self, target: &str, reference: &str) -> Result<Option<String>> {
        let root = self.notes_dir.canonicalize()?;
        let canvas = self.move_path(target)?;
        let file = Path::new(reference);
        anyhow::ensure!(
            !reference.is_empty()
                && !reference.contains('\0')
                && (!reference.contains('\\') || (cfg!(windows) && file.is_absolute())),
            OperationError::new(
                ErrorCode::InvalidInput,
                "Canvas file reference must use a public file path"
            )
        );
        let relative = if file.is_absolute() {
            let path = file.strip_prefix(&root);
            // Windows canonical paths use a verbatim prefix; user-supplied drive paths need not.
            #[cfg(windows)]
            let path = path.or_else(|error| {
                let drive = root
                    .to_str()
                    .and_then(|s| s.strip_prefix(r"\\?\"))
                    .ok_or(error)?;
                file.strip_prefix(drive)
            });
            path.map_err(|_| {
                OperationError::new(
                    ErrorCode::InvalidInput,
                    "Canvas file reference resolves outside the vault",
                )
            })?
            .to_path_buf()
        } else {
            // Joining onto a verbatim Windows path would collapse unvalidated `..` components.
            canvas
                .strip_prefix(&root)?
                .parent()
                .expect("public document parent")
                .join(file)
        };
        let mut normalized = PathBuf::new();
        for component in relative.components() {
            match component {
                Component::ParentDir => {
                    anyhow::ensure!(
                        normalized.pop(),
                        OperationError::new(
                            ErrorCode::InvalidInput,
                            "Canvas file reference resolves outside the vault"
                        )
                    );
                }
                Component::CurDir => {}
                Component::Normal(name) => {
                    normalized.push(name);
                    // Check before processing `..`: a symlink changes its filesystem meaning.
                    let id = normalized
                        .to_str()
                        .ok_or_else(|| {
                            OperationError::new(
                                ErrorCode::InvalidInput,
                                "Canvas file reference must be UTF-8",
                            )
                        })?
                        .replace('\\', "/");
                    self.move_path(&id)?;
                }
                _ => anyhow::bail!(OperationError::new(
                    ErrorCode::InvalidInput,
                    "Invalid Canvas file reference"
                )),
            }
        }
        let id = normalized
            .to_str()
            .ok_or_else(|| {
                OperationError::new(
                    ErrorCode::InvalidInput,
                    "Canvas file reference must be UTF-8",
                )
            })?
            .replace('\\', "/");
        let resolved = self.move_path(&id)?;
        if !resolved.try_exists()? {
            return Ok(None);
        }
        anyhow::ensure!(
            resolved.is_file(),
            OperationError::new(
                ErrorCode::InvalidInput,
                "Canvas file reference must identify a regular file"
            )
        );
        Ok(Some(id))
    }
}

impl SavedDataWriter<'_> {
    /// A new snapshot means create-only. Never make missing directories or follow aliases.
    pub fn publish_visual(&self, baseline: &DocumentSnapshot, source: &str) -> Result<Publication> {
        let storage = self.storage();
        let id = baseline.id();
        ensure!(
            matches!(
                Path::new(id).extension().and_then(|s| s.to_str()),
                Some("canvas" | "draw")
            ) && storage.catalog_file_visible(id, false, &[])
                && source.len() <= 16 * 1024 * 1024,
            OperationError::new(
                ErrorCode::InvalidInput,
                "Expected a visible .canvas or .draw document up to 16 MiB"
            )
        );
        let path = storage.move_path(id)?;
        let result = if baseline.exists() {
            storage.save_at_locked(path, baseline, source)
        } else {
            crate::fsutil::atomic_create(&path, source.as_bytes())
                .map(|()| DocumentSnapshot::loaded(id.to_owned(), source.to_owned()))
        };
        storage.reconcile_edit(baseline, source, result)
    }
}
