use crate::config::{ClinConfig, document, vaults::same_vault};
use anyhow::ensure;
use serde_json::json;
pub struct VaultSelection {
    pub previous: PathBuf,
    pub target: PathBuf,
    pub changed: bool,
    pub migration: Option<crate::local_state::StorageMigrationState>,
}

impl VaultContext {
    fn current_config(&self, locked: &document::ConfigFile) -> Result<ClinConfig> {
        ClinConfig::read_existing(
            &locked.path,
            self.config
                .saved_source
                .as_ref()
                .is_some_and(|(_, source)| source.is_none()),
        )
    }

    pub fn set_vault(
        &self,
        next: Option<PathBuf>,
        paths: &crate::paths::AppPaths,
    ) -> Result<VaultSelection> {
        let locked = document::ConfigFile::lock(&self.config_path, false)?;
        let mut config = self.current_config(&locked)?;
        let previous = config.configured_vault()?;
        let changed = config.core.storage_path != next;
        config.core.storage_path = next;
        let target = config.configured_vault()?;
        let mut migration = None;
        if changed {
            config.save_locked(&locked)?;
            if !same_vault(&previous, &target) {
                match crate::local_state::record_storage_migration(
                    &paths.state_path(),
                    &previous,
                    &target,
                ) {
                    Ok(state) => migration = state.storage_migration,
                    Err(error) => {
                        let mut failure = OperationError::new(
                            ErrorCode::PartialCompletion,
                            "Storage selection was saved, but its migration record failed. Vault data was not moved.",
                        );
                        failure.details = json!({"published": true, "config_path": locked.path,
                        "path": target, "previous_path": previous, "migration_recorded": false});
                        return Err(anyhow::Error::new(failure).context(error));
                    }
                }
            }
        }

        Ok(VaultSelection {
            previous,
            target,
            changed,
            migration,
        })
    }

    pub fn set_goals(
        &self,
        words: Option<usize>,
        notes: Option<usize>,
    ) -> Result<(PathBuf, crate::config::GoalsConfig, bool)> {
        let locked = document::ConfigFile::lock(&self.config_path, false)?;
        let mut config = self.current_config(&locked)?;
        ensure!(
            config.features.goals.is_enabled(),
            OperationError::new(ErrorCode::FeatureDisabled, "Goals are disabled.")
        );
        let before = config.goals.clone();
        if let Some(words) = words {
            config.goals.word_goal = words;
        }
        if let Some(notes) = notes {
            config.goals.note_goal = notes;
        }
        let changed = config.goals != before;
        if changed {
            config.save_locked(&locked)?;
        }

        Ok((locked.path.clone(), config.goals, changed))
    }
}
use crate::operation::{ErrorCode, OperationError};
use crate::storage::Storage;
use anyhow::Result;
use std::path::PathBuf;

/// Command options stay local so shell invocations can use independent contexts.
pub struct VaultContext {
    pub config: ClinConfig,
    pub config_path: PathBuf,
    pub vault: PathBuf,
}

impl VaultContext {
    pub fn open(config: Option<PathBuf>, vault: Option<PathBuf>) -> Result<Self> {
        let explicit = config.is_some();
        let config_path = config.map_or_else(ClinConfig::config_path, Ok)?;
        let config = ClinConfig::read_existing(&config_path, !explicit).map_err(|error| {
            if error.downcast_ref::<std::io::Error>().is_some() {
                error
            } else {
                OperationError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid configuration: {error:#}"),
                )
                .into()
            }
        })?;
        let vault = match vault.or_else(|| config.core.storage_path.clone()) {
            Some(path) => crate::config::expand_path(&path.to_string_lossy()),
            None => ClinConfig::default_storage_path()?,
        };
        Ok(Self {
            config,
            config_path,
            vault: std::path::absolute(vault)?,
        })
    }

    pub fn storage(&self) -> Result<Storage> {
        Storage::open_existing(&self.config, &self.vault, &self.config_path)
    }
}
