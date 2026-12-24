use clin_core::catalog::PathChange;
use clin_core::watcher::{WatchedFsEvent, poll};
use notify::{
    Event, EventKind,
    event::{ModifyKind, RenameMode},
};
use std::sync::{atomic::AtomicBool, mpsc::sync_channel};
use std::time::{Duration, Instant};

#[test]
fn paired_renames_are_incremental_but_unknown_changes_reconcile() {
    let vault = tempfile::tempdir().expect("vault");
    let root = vault.path();
    let (tx, rx) = sync_channel(2);
    let overflow = AtomicBool::new(false);
    let mut pending = Vec::new();
    let mut started = None;
    let mut send = |event| {
        tx.send(WatchedFsEvent {
            event,
            observed_at: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("monotonic clock"),
        })
        .expect("receiver");
        poll(root, &rx, &overflow, &mut pending, &mut started, |_| {})
    };
    let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(root.join("a.md"));
    let paired = send(rename.clone().add_path(root.join("b.md")));
    assert!(!paired.reconcile);
    assert!(paired.paths.contains(&PathChange::Remove("a.md".into())));
    assert!(paired.paths.contains(&PathChange::Upsert("b.md".into())));
    assert!(send(rename).reconcile);
    overflow.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(send(Event::new(EventKind::Any)).overflow);
}
