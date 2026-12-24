use clin_core::config::ClinConfig;
use clin_core::operation::{ErrorCode, error_code};
use clin_core::storage::Storage;
use std::fs;

#[cfg(unix)]
#[test]
fn text_summaries_obey_document_boundaries() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir()?;
    let profile = root.path().join("config.toml");
    let config = ClinConfig::read_existing(&profile, true)?;
    let vault = root.path().join("vault");
    fs::create_dir_all(vault.join(".clin"))?;
    let storage = Storage::open_existing(&config, &vault, &profile)?;
    fs::write(vault.join("public.md"), "Public")?;
    symlink("public.md", vault.join("alias.md"))?;
    assert_eq!(storage.load_note_summary("alias.md")?.title, "alias");
    assert_eq!(storage.load_note("alias.md")?.content, "Public");

    for (id, target) in [
        ("hidden.md", ".clin/private.md"),
        ("outside.txt", "../other.txt"),
        ("broken.md", "missing.md"),
    ] {
        if id != "broken.md" {
            fs::write(
                vault.join(target),
                "---\ntitle: Secret\ntags: [private]\n---\n[[private]]",
            )?;
        }
        symlink(target, vault.join(id))?;
        assert!(storage.load_note(id).is_err());
        assert!(storage.load_note_summary(id).is_err(), "{id}");
    }
    Ok(())
}

#[test]
fn inspection_and_competing_clients() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile/config.toml");
    let config = ClinConfig::read_existing(&profile, true)?;
    let vault = root.path().join("vault");
    let open = || Storage::open_existing(&config, &vault, &profile);
    assert!(open().is_err());
    assert!(!vault.exists());
    fs::create_dir(&vault)?;
    let path = vault.join("one.md");
    let original = "\u{feff}# One\r\n[[Two]]\r\n";
    fs::write(&path, original)?;
    let (a, b) = (open()?, open()?);
    assert_eq!(a.list_note_ids(false, false)?, ["one.md"]);
    let first = a.load_note("one.md")?.baseline.expect("first revision");
    let second = b.load_note("one.md")?.baseline.expect("second revision");
    assert_eq!(first.source(), original);
    assert_eq!(fs::read_to_string(&path)?, original);
    assert_eq!(fs::read_dir(&vault)?.count(), 1);
    assert_eq!(fs::read_dir(root.path())?.count(), 1);

    a.saved_data_writer()?.save_document(&first, "winner\n")?;
    let working = String::from("unsaved\n");
    let stale = b
        .save_document(&second, &working)
        .expect_err("stale revision must fail");
    assert_eq!(error_code(&stale), ErrorCode::StaleRevision);
    assert_eq!(fs::read_to_string(&path)?, "winner\n");
    let current = b.load_note("one.md")?.baseline.expect("reloaded revision");
    b.save_document(&current, &working)?;
    assert_eq!(fs::read_to_string(&path)?, working);
    Ok(())
}
