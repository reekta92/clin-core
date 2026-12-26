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

## Editing without startup migrations

For an explicit edit of an existing public note, pass the displayed revision to
`Storage::open_edit`. On the first committed change acquire `DraftWorker::for_edit`.
Prepare once with `NoteEdit`, flush the checkpoint, then call `Storage::publish_edit`.
Adopt the returned snapshot even if more input arrived. Serialize checkpoint, publication
and cleanup: never call `finish_draft` for an earlier generation after submitting a newer one.
`storage::editing` supplies the two-second idle deadline and busy-only retry policy.
An unconfirmed partial publication needs review, not another write.

`Storage::review_draft(index)` inspects one record after active workers release their
leases. `resolve_draft` rechecks its version, disk contents and eligibility under locks.
Use Apply for a valid matching baseline, Cleanup for already published bytes, and Discard
only with confirmation. Structured editor input is not canonical source. Leave unsupported
records in place. See [editing tests](tests/editing.rs).

`SearchWorker::standalone` needs no catalog or persisted cache. Match revisions against
a fresh load before opening the indicated one-based body line.

## Preview and approval

For template creation, load the exact scanned filename including `.toml`,
check the snapshot revision and use `Template::render_checked` with
`Storage::folder_template_variables`. Prepare and validate the source once.
Recheck the profile with `ClinConfig::check_current`, template revision and
variables before publishing the approved bytes with
`saved_data_writer()?.create_markdown(id, source)`. This requires an existing
public parent, forbids aliases and never replaces an existing note.
Calendar link writes now reject aliases and non-writable or excluded notes.

## Checks

Run `cargo test --locked`, `cargo clippy --locked --all-targets -- -D warnings` and
`bash scripts/check-consumer.sh`. The latter checks all target dependencies and runs a separate
client against an extracted package. It does not publish anything.

Extracted from `clin-rs` revision `d33c5dcd` under GPL-3.0-only. See [LICENSE](LICENSE).
