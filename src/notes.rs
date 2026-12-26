//! Validation and exact path/title resolution for saved notes.
use crate::frontmatter::properties::PropertyDocument;
use crate::operation::{ErrorCode, OperationError};
use crate::storage::{Storage, documents::DocumentSnapshot};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

/// One editor snapshot. View state and incomplete field contents stay with the host.
pub struct NoteEdit<'a> {
    pub baseline: &'a DocumentSnapshot,
    pub title: std::borrow::Cow<'a, str>,
    pub loaded_title: Option<&'a str>,
    pub yaml: Option<String>,
    pub body: std::sync::Arc<str>,
    pub property_pending: bool,
}

impl NoteEdit<'_> {
    pub fn working_source(&self) -> Result<String> {
        use crate::frontmatter::properties::{PropertyFrame, parse_mapping};
        let frame = PropertyFrame::parse(self.baseline.source())?;
        anyhow::ensure!(!self.property_pending, "Unfinished property edit");
        let yaml = if let Some(yaml) = self.yaml.as_deref() {
            parse_mapping(yaml).context("Invalid frontmatter; repair it before saving")?;
            yaml
        } else {
            frame.yaml()
        };
        let source = frame.with_yaml_and_body(yaml, &self.body);
        // A delimiter typed into a headerless body must not silently become metadata.
        let parsed = PropertyFrame::parse(&source)?;
        anyhow::ensure!(
            parsed.body.replace("\r\n", "\n") == self.body.replace("\r\n", "\n"),
            "Ambiguous body: the opening lines would be read as frontmatter"
        );
        Ok(source)
    }

    /// Apply the same managed-property policy for autosave and recoverable drafts.
    pub fn prepare(&self, storage: &Storage, updated_at: u64) -> Result<String> {
        let source = self.working_source()?;
        let title_changed = self.loaded_title.map_or_else(
            || {
                self.title
                    != crate::frontmatter::parse(self.baseline.source())
                        .0
                        .title
                        .unwrap_or_default()
            },
            |old| self.title != old,
        );
        storage.prepare_note_source(
            self.baseline.id(),
            Some(self.baseline),
            &source,
            &self.title,
            title_changed,
            None,
            updated_at,
        )
    }
}

#[derive(Serialize)]
pub struct NoteInfo {
    pub path: String,
    pub title: String,
    pub revision: String,
    pub tags: Vec<String>,
    pub pinned: bool,
}

fn invalid(error: impl std::fmt::Display) -> anyhow::Error {
    OperationError::new(ErrorCode::InvalidInput, error.to_string()).into()
}

pub fn note_path(storage: &Storage, path: &str) -> Result<()> {
    storage.document_path(path)?;
    if !is_note(path) {
        return Err(OperationError::new(
            ErrorCode::Unsupported,
            "Note commands require a .md or .txt path.",
        )
        .into());
    }
    Ok(())
}

pub fn info(snapshot: &DocumentSnapshot) -> Result<NoteInfo> {
    let document = PropertyDocument::parse(snapshot.source()).map_err(invalid)?;
    if let Some(tags) = document.properties.get("tags") {
        crate::storage::metadata::PropertyTypes::default()
            .validate("tags", tags)
            .map_err(invalid)?;
    }
    let (frontmatter, _) = crate::frontmatter::parse(snapshot.source());
    Ok(NoteInfo {
        path: snapshot.id().to_owned(),
        title: frontmatter.title.unwrap_or_else(|| {
            Path::new(snapshot.id())
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("Untitled note")
                .to_owned()
        }),
        revision: snapshot.revision(),
        tags: crate::storage::metadata::property_tags(document.properties.get("tags")),
        pinned: frontmatter.pinned,
    })
}

pub fn validate_source(storage: &Storage, source: &str) -> Result<()> {
    let parsed = PropertyDocument::parse(source).map_err(invalid)?;
    let types = storage.load_property_types()?;
    for (key, value) in parsed.properties {
        if let Some(key) = key.as_str() {
            types.validate(key, &value).map_err(invalid)?;
        }
    }
    Ok(())
}

pub fn resolve(storage: &Storage, path: Option<String>, title: Option<String>) -> Result<String> {
    if let Some(path) = path {
        note_path(storage, &path)?;
        return Ok(path);
    }
    let title = title.context("a path or --title is required")?;
    let scan = storage.scan_vault(false, false)?;
    if !scan.complete {
        return Err(OperationError::new(
            ErrorCode::PartialCompletion,
            "Cannot resolve a title from an incomplete vault scan; use its explicit path.",
        )
        .into());
    }
    let mut candidates = Vec::new();
    for entry in scan.files {
        if !is_note(&entry.id) {
            continue;
        }
        let snapshot = storage.load_document(&entry.id)?;
        if info(&snapshot)?.title.to_lowercase() == title.trim().to_lowercase() {
            candidates.push(entry.id);
        }
    }
    match candidates.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(
            OperationError::new(ErrorCode::NotFound, "No note matches the supplied title.").into(),
        ),
        _ => {
            let mut error = OperationError::new(
                ErrorCode::AmbiguousTarget,
                "Multiple notes match the title; use an explicit path.",
            );
            error.details = serde_json::json!({"paths": candidates});
            Err(error.into())
        }
    }
}

pub fn is_note(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "md" | "txt"))
}
