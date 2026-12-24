# clin-core

Rust library for [Clin](https://github.com/reekta92/clin-rs) Markdown vaults.
Requires Rust 1.90 or later. No terminal, GUI, command parser, or application dependency.

## Reading existing files

`cargo run --locked --example browse -- /path/config.toml /path/vault [query]`
prints matching note IDs, revisions, outlines and links. See [the example](examples/browse.rs).
`VaultContext::open` resolves explicit config and vault paths. Calling `storage()` opens an existing
vault without initializing it, replaying recovery, creating caches or starting workers.
Check scan completeness before treating a missing ID as a deletion.

## Writing and recovery

- For non-interactive mutations, take a short-lived `Storage::saved_data_writer()` after acquiring
  input. It rejects pending recovery. Never hold it while waiting for input or the network.
- Interactive hosts can use `AppPaths::from_roots`, `ClinConfig::load_profile` and
  `Storage::initialize` with an explicit vault. Initialization can migrate data and recover drafts.
  The drawing validator must decode the legacy format; return false to leave unrecognized files untouched.
- Keep the original `DocumentSnapshot` from load. Use `prepare_note_source` for managed
  frontmatter (or `NoteEdit::prepare` for a working header and body) then `save_prepared_note`,
  or `save_document` for an existing verbatim document.
  On `StaleRevision`, keep the edit and reload before resolving the conflict. Do not retry
  partial publication blindly. Use `DraftWorker` lazily, flush before shutdown, and call
  `finish_draft` only after successful publication. See [interactive tests](tests/interactive.rs).
- Use `catalog::start` with `Startup::Blocking` or `Startup::Cached` for interactive loading.
  Keep watcher, catalog and search channels per vault. Drain notifications with `watcher::poll`;
  invalidate previews immediately and reconcile on overflow. Apply current catalog generations
  with `catalog::apply_event`. On switch, drop the watcher, cancel outstanding searches by
  advancing their generation, flush drafts, call `catalog::shutdown` and drop the old channels.

## Checks

Run `cargo test --locked`, `cargo clippy --locked --all-targets -- -D warnings` and
`bash scripts/check-consumer.sh`. The latter checks all target dependencies and runs a separate
client against an extracted package. It does not publish anything.

Extracted from `clin-rs` revision `d33c5dcd` under GPL-3.0-only. See [LICENSE](LICENSE).
