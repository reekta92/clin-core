use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

mod documents;
mod variables;
pub use variables::{DEFAULT_FOLDER_TEMPLATE_CONFIG, FOLDER_TEMPLATE_CONFIG, FolderTemplateConfig};

pub fn is_folder_template_config(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == FOLDER_TEMPLATE_CONFIG)
}

use anyhow::{Context, Result};
use jiff::Zoned;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Template {
    pub name: String,

    #[serde(default)]
    pub title: TitleConfig,

    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub frontmatter: toml::Table,

    #[serde(default)]
    pub content: ContentConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TitleConfig {
    #[serde(default)]
    pub template: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ContentConfig {
    #[serde(default)]
    pub template: String,
}

#[derive(Debug, Clone)]
pub struct RenderedTemplate {
    pub title: Option<String>,
    pub content: String,
    pub missing_variables: Vec<String>,
}

impl RenderedTemplate {
    pub fn warning(&self) -> Option<String> {
        (!self.missing_variables.is_empty()).then(|| {
            format!(
                "Unknown template variables (left literal): {}",
                self.missing_variables.join(", ")
            )
        })
    }
}

impl Template {
    pub fn parse(source: &str) -> Result<Self> {
        toml::from_str(source).map_err(|error| {
            crate::operation::OperationError::new(
                crate::operation::ErrorCode::InvalidInput,
                format!("Invalid template: {error}"),
            )
            .into()
        })
    }

    pub fn load(path: &Path) -> Result<Self> {
        let content = crate::storage::documents::read_bounded_text(path, 16 * 1024 * 1024)
            .context("failed to read template file")?;
        Self::parse(&content)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let content = toml::to_string_pretty(self).context("failed to serialize template")?;

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("failed to create templates directory")?;
        }

        crate::fsutil::atomic_write_str(path, &content).context("failed to write template file")?;

        Ok(())
    }

    pub fn render(&self) -> RenderedTemplate {
        self.render_with_variables(&BTreeMap::new())
    }

    pub fn render_with_variables(&self, custom: &BTreeMap<String, String>) -> RenderedTemplate {
        self.render_inner(custom, false)
            .expect("permissive template rendering")
    }

    /// Reject failed property merges and limit the combined substitution output.
    pub fn render_checked(&self, custom: &BTreeMap<String, String>) -> Result<RenderedTemplate> {
        self.render_inner(custom, true)
    }

    fn render_inner(
        &self,
        custom: &BTreeMap<String, String>,
        strict: bool,
    ) -> Result<RenderedTemplate> {
        let vars = TemplateVariables::now();
        let mut missing = BTreeSet::new();
        let mut remaining = if strict { 16 * 1024 * 1024 } else { usize::MAX };
        let mut expand =
            |text: &str| vars.substitute_with(text, custom, &mut missing, &mut remaining);
        let title = self
            .title
            .template
            .as_deref()
            .map(&mut expand)
            .transpose()?;
        let mut content = expand(&self.content.template)?;
        if !self.frontmatter.is_empty() {
            let changes = self
                .frontmatter
                .iter()
                .map(|(k, v)| Ok((k.clone(), Some(toml_value_to_yaml(v, &mut expand)?))))
                .collect::<Result<Vec<_>>>()?;
            match crate::frontmatter::properties::edit_properties(&content, &changes) {
                Ok(merged) => content = merged,
                Err(error) if strict => return Err(error),
                Err(_) => {}
            }
        }
        Ok(RenderedTemplate {
            title,
            content,
            missing_variables: missing.into_iter().collect(),
        })
    }
}

fn toml_value_to_yaml(
    value: &toml::Value,
    expand: &mut impl FnMut(&str) -> Result<String>,
) -> Result<serde_yaml_ng::Value> {
    use serde_yaml_ng::Value;
    Ok(match value {
        toml::Value::String(s) => Value::String(expand(s)?),
        toml::Value::Integer(i) => Value::Number((*i).into()),
        toml::Value::Float(f) => Value::Number((*f).into()),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(dt) => Value::String(dt.to_string()),
        toml::Value::Array(items) => Value::Sequence(
            items
                .iter()
                .map(|v| toml_value_to_yaml(v, expand))
                .collect::<Result<_>>()?,
        ),
        toml::Value::Table(tbl) => Value::Mapping(
            tbl.iter()
                .map(|(k, v)| Ok((Value::String(k.clone()), toml_value_to_yaml(v, expand)?)))
                .collect::<Result<_>>()?,
        ),
    })
}

#[derive(Debug, Clone)]
struct TemplateVariables {
    pub date: String,
    pub datetime: String,
    pub time: String,
    pub weekday: String,
    pub year: String,
    pub month: String,
    pub day: String,
}

impl TemplateVariables {
    pub fn now() -> Self {
        let now = Zoned::now();
        Self {
            date: now.strftime("%Y-%m-%d").to_string(),
            datetime: now.strftime("%Y-%m-%d %H:%M").to_string(),
            time: now.strftime("%H:%M").to_string(),
            weekday: now.strftime("%A").to_string(),
            year: now.strftime("%Y").to_string(),
            month: now.strftime("%m").to_string(),
            day: now.strftime("%d").to_string(),
        }
    }

    #[cfg(test)]
    fn substitute(&self, template: &str) -> String {
        let mut remaining = usize::MAX;
        self.substitute_with(
            template,
            &BTreeMap::new(),
            &mut BTreeSet::new(),
            &mut remaining,
        )
        .unwrap()
    }

    fn substitute_with(
        &self,
        template: &str,
        custom: &BTreeMap<String, String>,
        missing: &mut BTreeSet<String>,
        remaining: &mut usize,
    ) -> Result<String> {
        let mut output = String::with_capacity(template.len().min(*remaining));
        let mut append = |text: &str| -> Result<()> {
            *remaining = remaining
                .checked_sub(text.len())
                .context("Template expansion exceeds 16 MiB")?;
            output.push_str(text);
            Ok(())
        };
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            append(&rest[..start])?;
            rest = &rest[start..];
            if let Some(boundary) = rest[1..].find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            {
                let end = boundary + 1;
                let name = &rest[1..end];
                if rest.as_bytes()[end] == b'}' && variables::is_variable_name(name) {
                    let value = match name {
                        "date" => Some(&self.date),
                        "datetime" => Some(&self.datetime),
                        "time" => Some(&self.time),
                        "weekday" => Some(&self.weekday),
                        "year" => Some(&self.year),
                        "month" => Some(&self.month),
                        "day" => Some(&self.day),
                        _ => custom.get(name),
                    };
                    if let Some(value) = value {
                        append(value)?;
                    } else {
                        append(&rest[..=end])?;
                        missing.insert(name.to_string());
                    }
                    rest = &rest[end + 1..];
                    continue;
                }
            }
            append("{")?;
            rest = &rest[1..];
        }
        append(rest)?;
        Ok(output)
    }
}

fn sanitize_filename(name: &str) -> String {
    let mut result = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            result.push(c.to_ascii_lowercase());
        } else if c == ' ' {
            result.push('_');
        }
    }
    if result.is_empty() {
        result = "template".to_string();
    }
    result
}

#[derive(Debug, Clone, Serialize)]
pub struct TemplateSummary {
    pub filename: String,
    pub name: String,
    pub path: String,
    pub revision: String,
}

pub struct TemplateScan {
    pub items: Vec<TemplateSummary>,
    pub warnings: Vec<String>,
}

impl crate::storage::Storage {
    pub fn ensure_templates_dir(&self) -> Result<()> {
        self.template_file_path("default.toml")?;
        fs::create_dir_all(&self.templates_dir).context("failed to create templates directory")?;
        self.template_file_path("default.toml")?;
        Ok(())
    }

    pub fn template_path(&self, name: &str) -> PathBuf {
        let filename = sanitize_filename(name);
        self.templates_dir.join(format!("{filename}.toml"))
    }

    pub fn list_templates(&self) -> Result<Vec<TemplateSummary>> {
        let mut items = self.scan_templates()?.items;
        items.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.filename.cmp(&b.filename))
        });
        Ok(items)
    }

    /// Inspect templates without repairing files or hiding individual parse failures.
    pub fn scan_templates(&self) -> Result<TemplateScan> {
        let mut result = TemplateScan {
            items: Vec::new(),
            warnings: Vec::new(),
        };
        let root = self
            .data_dir
            .canonicalize()
            .context("failed to resolve template vault")?;
        let relative = self
            .templates_dir
            .strip_prefix(&self.data_dir)
            .context("templates directory must be inside the vault")?;
        let mut directory = root;
        for part in relative.components() {
            anyhow::ensure!(
                matches!(part, std::path::Component::Normal(_)),
                crate::operation::OperationError::new(
                    crate::operation::ErrorCode::InvalidInput,
                    "Invalid templates directory."
                )
            );
            directory.push(part);
            match fs::symlink_metadata(&directory) {
                Ok(metadata) => anyhow::ensure!(
                    metadata.is_dir() && !metadata.file_type().is_symlink(),
                    crate::operation::OperationError::new(
                        crate::operation::ErrorCode::InvalidInput,
                        "Template directories must be real directories."
                    )
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
                Err(error) => return Err(error.into()),
            }
        }
        for entry in fs::read_dir(&directory).context("failed to read templates directory")? {
            let entry = entry.context("failed to read template entry")?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .context("template filename must be UTF-8")?;
            let loaded = (|| -> Result<_> {
                let metadata = fs::symlink_metadata(&path)?;
                anyhow::ensure!(
                    metadata.is_file() && !metadata.file_type().is_symlink(),
                    "template must be a regular non-symlink file"
                );
                let snapshot = self.load_template_document(&path)?;
                Ok((Template::parse(snapshot.source())?, snapshot))
            })();
            match loaded {
                Ok((template, snapshot)) => result.items.push(TemplateSummary {
                    filename: name.to_owned(),
                    name: template.name,
                    path: snapshot.id().to_owned(),
                    revision: snapshot.revision(),
                }),
                Err(error) => result
                    .warnings
                    .push(format!("{}: {error:#}", path.display())),
            }
        }
        result.items.sort_by(|a, b| a.filename.cmp(&b.filename));
        result.warnings.sort();
        Ok(result)
    }

    pub fn load_template(&self, filename: &str) -> Result<Template> {
        let path = self.template_path(filename);
        Template::parse(self.load_template_document(&path)?.source())
    }

    pub fn save_template(&self, filename: &str, template: &Template) -> Result<()> {
        let _guard = self.write_guard()?;
        let path = self.template_path(filename);
        let source = toml::to_string_pretty(template)?;
        match self.load_template_document(&path) {
            Ok(baseline) => {
                self.save_template_document_to_locked(&baseline, &source, &path)?;
            }
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                self.create_template_document_locked(&path, &source)?;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub fn delete_template(&self, filename: &str) -> Result<()> {
        let _guard = self.write_guard()?;
        let path = self.template_path(filename);
        let baseline = self.load_template_document(&path)?;
        self.delete_template_document_locked(&baseline)
    }

    pub fn load_default_template(&self) -> Option<Template> {
        self.load_template("default").ok()
    }

    pub fn has_templates(&self) -> bool {
        fs::read_dir(&self.templates_dir)
            .map(|mut e| e.next().is_some())
            .unwrap_or(false)
    }

    pub fn create_example_templates(&self) -> Result<Vec<TemplateSummary>> {
        let _guard = self.write_guard()?;
        self.create_example_templates_locked()
    }

    pub(crate) fn create_example_templates_locked(&self) -> Result<Vec<TemplateSummary>> {
        self.template_file_path("meeting.toml")?;
        match fs::read_dir(&self.templates_dir) {
            Ok(mut entries) => {
                if let Some(entry) = entries.next() {
                    entry?;
                    return Ok(Vec::new());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let meeting = Template {
            name: "Meeting Notes".to_string(),
            title: TitleConfig {
                template: Some("Meeting - {date}".to_string()),
            },
            frontmatter: toml::Table::new(),
            content: ContentConfig {
                template: r"# Meeting Notes

**Date:** {date}
**Time:** {time}

## Attendees

- 

## Agenda

1. 

## Discussion

## Action Items

- [ ] 

## Next Meeting

"
                .to_string(),
            },
        };

        let todo = Template {
            name: "Todo List".to_string(),
            title: TitleConfig {
                template: Some("Tasks - {date}".to_string()),
            },
            frontmatter: toml::Table::new(),
            content: ContentConfig {
                template: r"# Tasks for {weekday}, {date}

## High Priority

- [ ] 

## Normal Priority

- [ ] 

## Low Priority

- [ ] 

## Notes

"
                .to_string(),
            },
        };

        let journal = Template {
            name: "Journal Entry".to_string(),
            title: TitleConfig {
                template: Some("Journal - {date}".to_string()),
            },
            frontmatter: toml::Table::new(),
            content: ContentConfig {
                template: r"# {weekday}, {date}

## How I'm feeling

## What happened today

## Grateful for

1. 
2. 
3. 

## Tomorrow's focus

"
                .to_string(),
            },
        };
        let examples = [("meeting", meeting), ("todo", todo), ("journal", journal)];
        let mut created = Vec::new();
        for (index, (filename, template)) in examples.iter().enumerate() {
            let source = toml::to_string_pretty(template)?;
            let snapshot = match self
                .create_template_document_locked(&self.template_path(filename), &source)
            {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    if created.is_empty()
                        && crate::operation::error_code(&error)
                            != crate::operation::ErrorCode::PartialCompletion
                    {
                        return Err(error);
                    }
                    let mut failure = crate::operation::OperationError::new(
                        crate::operation::ErrorCode::PartialCompletion,
                        "Some example templates were created; initialization stopped.",
                    );
                    let failed = error
                        .downcast_ref::<crate::operation::OperationError>()
                        .cloned()
                        .unwrap_or_else(|| {
                            crate::operation::OperationError::new(
                                crate::operation::error_code(&error),
                                format!("{error:#}"),
                            )
                        });
                    failure.details = serde_json::json!({"published": true, "completed": created,
                    "failed": {"filename": filename, "error": failed}, "unattempted": examples[index + 1..].iter().map(|(name, _)| name).collect::<Vec<_>>()});
                    return Err(anyhow::Error::new(failure).context(error));
                }
            };
            created.push(TemplateSummary {
                filename: (*filename).to_owned(),
                name: template.name.clone(),
                path: snapshot.id().to_owned(),
                revision: snapshot.revision(),
            });
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_storage(dir: &std::path::Path) -> crate::storage::Storage {
        crate::storage::Storage {
            data_dir: dir.to_path_buf(),
            config_dir: dir.to_path_buf(),
            notes_dir: dir.to_path_buf(),
            templates_dir: dir.to_path_buf(),
            skip_dir_patterns: Vec::new(),
            frontmatter_policy: crate::frontmatter::WritePolicy::default(),
        }
    }

    #[test]
    fn test_template_toml_roundtrip() {
        let template = Template {
            name: "Test".to_string(),
            title: TitleConfig {
                template: Some("Title - {date}".to_string()),
            },
            frontmatter: toml::Table::new(),
            content: ContentConfig {
                template: "Content here".to_string(),
            },
        };

        let toml_str = toml::to_string_pretty(&template).unwrap();
        let parsed: Template = toml::from_str(&toml_str).unwrap();

        assert_eq!(template.name, parsed.name);
        assert_eq!(template.title.template, parsed.title.template);
        assert_eq!(template.content.template, parsed.content.template);
    }

    #[test]
    fn checked_template_refuses_bad_header_and_excess_expansion() -> Result<()> {
        let mut template = Template::parse("name='Meeting'\n[frontmatter]\ncount=2")?;
        template.content.template = "---\ntitle: [\n---\nBody".into();
        assert!(template.render_checked(&BTreeMap::new()).is_err());
        template.content.template = "{team}".repeat(100_000);
        let vars = BTreeMap::from([("team".into(), "x".repeat(4096))]);
        assert!(template.render_checked(&vars).is_err());
        template.content.template = "{team} {unknown}".into();
        let result = template.render_checked(&vars)?;
        assert!(result.content.contains("count: 2"));
        assert_eq!(result.missing_variables, ["unknown"]);
        Ok(())
    }

    #[test]
    fn approved_creation_requires_direct_existing_parent_and_never_replaces() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let storage = test_storage(dir.path());
        let writer = storage.saved_data_writer()?;
        assert!(writer.create_markdown("team/A.md", "one").is_err());
        fs::create_dir(dir.path().join("team"))?;
        writer.create_markdown("team/A.md", "one")?;
        assert!(writer.create_markdown("team/A.md", "two").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("team", dir.path().join("alias"))?;
            assert!(writer.create_markdown("alias/B.md", "two").is_err());
            drop(writer);
            let store = crate::calendar::store::Store::load(&storage)?;
            let revision = storage.load_document("team/A.md")?.revision();
            assert!(
                store
                    .link_note(
                        &storage,
                        "alias/A.md",
                        "missing",
                        Some(&revision),
                        false,
                        &false.into()
                    )
                    .is_err()
            );
        }
        assert_eq!(fs::read_to_string(dir.path().join("team/A.md"))?, "one");
        Ok(())
    }

    #[test]
    fn test_template_variables_substitution() {
        let vars = TemplateVariables {
            date: "2026-03-28".to_string(),
            datetime: "2026-03-28 14:30".to_string(),
            time: "14:30".to_string(),
            weekday: "Saturday".to_string(),
            year: "2026".to_string(),
            month: "03".to_string(),
            day: "28".to_string(),
        };

        let template = "Meeting on {date} at {time}";
        let result = vars.substitute(template);
        assert_eq!(result, "Meeting on 2026-03-28 at 14:30");
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("Meeting Notes"), "meeting_notes");
        assert_eq!(sanitize_filename("todo-list"), "todo-list");
        assert_eq!(sanitize_filename("My Template!"), "my_template");
        assert_eq!(sanitize_filename(""), "template");
    }

    #[test]
    fn delete_removes_template_file() {
        let dir = tempfile::tempdir().unwrap();
        let storage = test_storage(dir.path());
        let template = Template {
            name: "Temp".to_string(),
            title: TitleConfig {
                template: Some("Temp {date}".to_string()),
            },
            frontmatter: toml::Table::new(),
            content: ContentConfig {
                template: "Body".to_string(),
            },
        };

        storage.save_template("to-delete", &template).unwrap();
        let path = storage.template_path("to-delete");
        assert!(path.exists());

        storage.delete_template("to-delete").unwrap();
        assert!(!path.exists());
    }
}
