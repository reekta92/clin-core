//! Read-only client: cargo run --example browse -- CONFIG VAULT [SEARCH]
use clin_core::context::VaultContext;
use clin_core::markdown::structure::metadata;
use clin_core::outline::parse::parse_outline;
use clin_core::search::{MatchMode, TextMatcher};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let config = args.next().ok_or("missing config path")?;
    let vault = args.next().ok_or("missing vault path")?;
    let query = args.next().unwrap_or_default();
    let matcher = TextMatcher::new(&query.to_string_lossy(), MatchMode::Literal);
    let context = VaultContext::open(Some(config.into()), Some(vault.into()))?;
    let storage = context.storage()?;
    let scan = storage.scan_catalog(false, &context.config.list.file_extensions)?;
    if !scan.complete {
        return Err(format!("Incomplete scan: {:?}", scan.warnings).into());
    }
    for entry in scan.files {
        if !clin_core::notes::is_note(&entry.id) {
            continue;
        }
        let summary = storage.load_note_summary_from_entry(&entry)?;
        if !matcher.matches(&summary.title) && !matcher.matches(&entry.id) {
            continue;
        }
        let note = storage.load_note(&entry.id)?;
        let revision = note.baseline.as_ref().ok_or("missing revision")?.revision();
        println!("{}: {} ({revision})", entry.id, note.title);
        for node in parse_outline(&note.title, &note.content) {
            println!("{}: {}", node.line, node.full_text());
        }
        println!("Links: {:?}", metadata(&note.content).links);
    }
    Ok(())
}
