//! Bounded vault notifications. The caller owns the watcher and polling cadence.
use crate::catalog::PathChange;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
};
use std::time::{Duration, Instant};

pub struct WatchedFsEvent {
    pub observed_at: Instant,
    pub event: notify::Event,
}

pub struct VaultWatcher {
    pub watcher: notify::RecommendedWatcher,
    pub events: Receiver<WatchedFsEvent>,
    pub overflow: Arc<AtomicBool>,
}

pub fn watch(notes_path: &Path) -> Result<VaultWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let (tx, rx) = std::sync::mpsc::sync_channel::<WatchedFsEvent>(1024);
    let overflow = Arc::new(AtomicBool::new(false));
    let ignored_root = notes_path.to_owned();
    let overflow_cb = overflow.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let observed_at = std::time::Instant::now();
        let event = match res {
            Ok(e) => e,
            Err(_) => {
                overflow_cb.store(true, Ordering::SeqCst);
                return;
            }
        };
        if event.need_rescan() {
            overflow_cb.store(true, Ordering::SeqCst);
            return;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        if !event.paths.is_empty() {
            let all_ignored = event.paths.iter().all(|p| {
                let path_str = p.to_string_lossy();
                p.strip_prefix(&ignored_root).is_ok_and(|relative| {
                    relative.components().next().is_some_and(|component| {
                        matches!(component.as_os_str().to_str(), Some(".clin" | ".git"))
                    })
                }) || path_str.contains("/.git/")
                    || path_str.contains("\\.git\\")
                    || path_str.ends_with(".tmp")
                    || path_str.ends_with(".lock")
                    || path_str.ends_with('~')
            });
            if all_ignored {
                return;
            }
        }

        if tx.try_send(WatchedFsEvent { observed_at, event }).is_err() {
            overflow_cb.store(true, Ordering::SeqCst);
        }
    })
    .context("File watcher failed to start")?;
    watcher
        .watch(notes_path, RecursiveMode::Recursive)
        .context("File watcher cannot watch vault")?;
    Ok(VaultWatcher {
        watcher,
        events: rx,
        overflow,
    })
}

#[derive(Default)]
pub struct Changes {
    pub templates_changed: bool,
    pub overflow: bool,
    pub reconcile: bool,
    pub paths: Vec<PathChange>,
}

/// Drain ready events, reporting dirty paths immediately and catalog changes after debounce.
pub fn poll(
    root: &Path,
    rx: &Receiver<WatchedFsEvent>,
    overflow: &AtomicBool,
    pending: &mut Vec<WatchedFsEvent>,
    started: &mut Option<Instant>,
    mut dirty: impl FnMut(&Path),
) -> Changes {
    let mut out = Changes {
        overflow: overflow.swap(false, Ordering::SeqCst),
        ..Changes::default()
    };
    while let Ok(evt) = rx.try_recv() {
        if evt.event.need_rescan() || pending.len() >= 512 {
            out.overflow = true;
            break;
        }
        if !matches!(evt.event.kind, notify::EventKind::Access(_)) {
            for path in &evt.event.paths {
                dirty(path);
                out.templates_changed |=
                    path.starts_with(root) && crate::templates::is_folder_template_config(path);
            }
            started.get_or_insert(evt.observed_at);
            pending.push(evt);
        }
    }
    if out.overflow {
        pending.clear();
        *started = None;
        out.reconcile = true;
        return out;
    }
    if started.is_none_or(|t| t.elapsed() < Duration::from_millis(250)) {
        return out;
    }
    *started = None;
    let mut changes = HashMap::new();
    for watched in pending.drain(..) {
        use notify::{
            EventKind,
            event::{ModifyKind, RemoveKind, RenameMode},
        };
        let ev = watched.event;
        let paired = matches!(
            ev.kind,
            EventKind::Modify(ModifyKind::Name(RenameMode::Both))
        ) && ev.paths.len() == 2;
        if ev.paths.is_empty() {
            out.reconcile = true;
            continue;
        }
        for (index, path) in ev.paths.iter().enumerate() {
            let Some(id) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
                out.reconcile = true;
                break;
            };
            let id = id.replace('\\', "/");
            if id.is_empty()
                || path.is_dir()
                || matches!(ev.kind, EventKind::Remove(RemoveKind::Folder))
            {
                out.reconcile = true;
                break;
            }
            let change = match ev.kind {
                EventKind::Remove(_) => PathChange::Remove(id.clone()),
                EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => {
                    PathChange::Upsert(id.clone())
                }
                _ if paired && index == 0 => PathChange::Remove(id.clone()),
                _ if paired => PathChange::Upsert(id.clone()),
                _ => {
                    out.reconcile = true;
                    break;
                }
            };
            changes.insert(id, change);
            if changes.len() > 512 {
                out.reconcile = true;
                break;
            }
        }
        if out.reconcile {
            break;
        }
    }
    if !out.reconcile {
        changes.retain(|id, _| !crate::templates::is_folder_template_config(Path::new(id)));
        out.paths = changes.into_values().collect();
    }
    out
}
