use clin_core::catalog::{self, Startup};
use clin_core::config::ClinConfig;
use clin_core::paths::AppPaths;
use clin_core::storage::Storage;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn blocking_and_cached_catalogs_converge_without_app_state() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let paths = AppPaths::from_roots(
        root.join("config.toml"),
        root.join("profile"),
        root.join("data"),
        root.join("cache"),
    )?;
    let config = ClinConfig::default();
    let vault = root.join("vault");
    fs::create_dir(&vault)?;
    fs::write(vault.join("a.md"), "# One")?;
    fs::write(vault.join(".private.md"), "hidden")?;
    let storage = Storage::open_existing(&config, &vault, paths.config_file())?;

    for startup in [Startup::Blocking, Startup::Cached, Startup::Cached] {
        let mut state = catalog::start(&storage, &config.list, Some(&paths), startup)?;
        assert_eq!(state.complete, startup == Startup::Blocking);
        while !state.complete {
            let mut event = state.events.recv_timeout(Duration::from_secs(5))?;
            catalog::apply_event(
                &mut event,
                state.generation.load(Ordering::SeqCst),
                &mut state.notes,
                &mut state.stamps,
                &mut state.folders,
                &mut state.complete,
            );
        }
        assert_eq!(state.notes.len(), 1);
        assert_eq!(state.notes[0].id, "a.md");
        assert!(state.stamps.contains_key("a.md"));
        assert_eq!(
            catalog::index(&config, &state.notes, 1).by_id.get("a.md"),
            Some(&0)
        );
        catalog::shutdown(&state.generation, &state.events, &state.commands);
    }
    Ok(())
}
