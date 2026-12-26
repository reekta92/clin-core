#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchLineHit {
    pub line_number: usize,
    pub snippet: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchNoteHit {
    pub note_id: std::sync::Arc<str>,
    pub revision: String,
    pub match_count: usize,
    pub lines: Vec<SearchLineHit>,
    pub truncated: bool,
}

use crate::storage::Storage;
use rayon::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

pub struct SearchRequest {
    pub generation: u64,
    pub query: String,
    pub candidate_ids: Box<[Arc<str>]>,
}

pub enum SearchEvent {
    Batch {
        generation: u64,
        hits: Vec<SearchNoteHit>,
        finished: bool,
        errors: usize,
        globally_truncated: bool,
    },
}

pub struct SearchWorker {
    pub req_tx: SyncSender<SearchRequest>,
    pub event_rx: Receiver<SearchEvent>,
}

impl SearchWorker {
    /// Search without starting a persisted catalog.
    pub fn standalone(storage: Storage, generation: Arc<AtomicU64>) -> anyhow::Result<Self> {
        Ok(Self::spawn(
            storage,
            crate::catalog::build_notes_worker_pool()?,
            generation,
        )?)
    }

    pub fn spawn(
        storage: Storage,
        pool: Arc<rayon::ThreadPool>,
        generation: Arc<AtomicU64>,
    ) -> std::io::Result<Self> {
        let (req_tx, req_rx) = sync_channel::<SearchRequest>(1);
        let (event_tx, event_rx) = sync_channel::<SearchEvent>(2);
        let worker_gen = generation;

        std::thread::Builder::new()
            .name("search-worker".to_string())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    if worker_gen.load(Ordering::SeqCst) != req.generation {
                        continue;
                    }

                    run_search(&storage, &pool, &req, &worker_gen, &event_tx);
                }
            })?;

        Ok(SearchWorker { req_tx, event_rx })
    }
}

fn send_event(
    event_tx: &SyncSender<SearchEvent>,
    event: SearchEvent,
    gen_atomic: &Arc<AtomicU64>,
    current_gen: u64,
) -> bool {
    let mut payload = event;
    loop {
        if gen_atomic.load(Ordering::SeqCst) != current_gen {
            return false;
        }
        match event_tx.try_send(payload) {
            Ok(()) => return true,
            Err(TrySendError::Full(evt)) => {
                std::thread::sleep(Duration::from_millis(1));
                payload = evt;
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }
}

fn run_search(
    storage: &Storage,
    pool: &rayon::ThreadPool,
    req: &SearchRequest,
    gen_atomic: &Arc<AtomicU64>,
    event_tx: &SyncSender<SearchEvent>,
) {
    let current_gen = req.generation;
    let query = &req.query;
    let matcher = crate::search::TextMatcher::new(query, crate::search::MatchMode::Literal);

    let mut global_line_count = 0usize;
    let mut cumulative_errors = 0usize;
    let mut globally_truncated = false;

    let chunks = req.candidate_ids.chunks(128);

    for chunk in chunks {
        if gen_atomic.load(Ordering::SeqCst) != current_gen {
            return;
        }

        // Keep only small summaries, not up to 128 full documents and their raw sources.
        let chunk_results: Vec<_> = pool.install(|| {
            chunk
                .par_iter()
                .map(|id| -> anyhow::Result<_> {
                    if gen_atomic.load(Ordering::Relaxed) != current_gen {
                        return Ok(None);
                    }
                    let note = storage.load_note(id)?;
                    let mut lines = Vec::new();
                    let mut match_count = 0;
                    for (idx, line) in note.content.lines().enumerate() {
                        if gen_atomic.load(Ordering::Relaxed) != current_gen {
                            return Ok(None);
                        }
                        if matcher.matches(line.trim()) {
                            match_count += 1;
                            if lines.len() < 200 {
                                lines.push(SearchLineHit {
                                    line_number: idx + 1,
                                    snippet: crate::fsutil::truncate_ellipsis(line.trim(), 56),
                                });
                            }
                        }
                    }
                    Ok((match_count > 0).then(|| SearchNoteHit {
                        note_id: id.clone(),
                        revision: note
                            .baseline
                            .expect("loaded note has a snapshot")
                            .revision(),
                        match_count,
                        truncated: match_count > lines.len(),
                        lines,
                    }))
                })
                .collect()
        });
        let mut hits = Vec::new();
        for result in chunk_results {
            if gen_atomic.load(Ordering::SeqCst) != current_gen {
                return;
            }
            let mut hit = match result {
                Ok(Some(hit)) => hit,
                Ok(None) => continue,
                Err(_) => {
                    cumulative_errors += 1;
                    continue;
                }
            };
            let remaining = 20_000 - global_line_count;
            if hit.lines.len() > remaining {
                hit.lines.truncate(remaining);
                hit.truncated = true;
                globally_truncated = true;
            }
            global_line_count += hit.lines.len();
            if !hit.lines.is_empty() {
                hits.push(hit);
            }
            if globally_truncated {
                break;
            }
        }

        if !hits.is_empty()
            && !send_event(
                event_tx,
                SearchEvent::Batch {
                    generation: current_gen,
                    hits,
                    finished: false,
                    errors: cumulative_errors,
                    globally_truncated,
                },
                gen_atomic,
                current_gen,
            )
        {
            return;
        }

        if globally_truncated {
            break;
        }
    }

    send_event(
        event_tx,
        SearchEvent::Batch {
            generation: current_gen,
            hits: Vec::new(),
            finished: true,
            errors: cumulative_errors,
            globally_truncated,
        },
        gen_atomic,
        current_gen,
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Note, Storage};
    use tempfile::TempDir;

    fn make_test_storage(dir: &std::path::Path) -> Storage {
        Storage {
            data_dir: dir.to_path_buf(),
            config_dir: dir.to_path_buf(),
            notes_dir: dir.to_path_buf(),
            templates_dir: dir.to_path_buf(),
            skip_dir_patterns: vec![],
            frontmatter_policy: crate::frontmatter::WritePolicy::default(),
        }
    }

    #[test]
    fn final_candidate_crossing_limit_reports_truncation() {
        let tmp = TempDir::new().unwrap();
        let storage = make_test_storage(tmp.path());
        let note = storage
            .create_document("hits.md", &"hit\n".repeat(200))
            .unwrap();
        storage
            .create_document("one.md", "---\ntitle: Hit\n---\nx\r\nHIT")
            .unwrap();
        let worker = SearchWorker::standalone(storage, Arc::new(AtomicU64::new(1))).unwrap();
        let mut ids = vec![Arc::from("hits.md"); 99];
        ids.extend([
            Arc::from("one.md"),
            Arc::from("missing.md"),
            Arc::from("hits.md"),
        ]);
        worker
            .req_tx
            .send(SearchRequest {
                generation: 1,
                query: "hit".into(),
                candidate_ids: ids.into(),
            })
            .unwrap();
        let SearchEvent::Batch {
            hits,
            errors,
            globally_truncated,
            ..
        } = worker
            .event_rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert_eq!(hits[0].revision, note.revision());
        assert_eq!(hits[99].lines[0].line_number, 2);
        assert_eq!(hits[100].lines.len(), 199);
        assert!(globally_truncated && hits[100].truncated);
        assert_eq!(errors, 1);
    }
    #[test]
    fn grep_search_caps_and_reports_errors() {
        let tmp = TempDir::new().unwrap();
        let mut storage = make_test_storage(tmp.path());

        let mut body = String::new();
        for i in 1..=300 {
            body.push_str(&format!("line {i} target_keyword\n"));
        }
        let note = Note {
            baseline: None,
            title: "Test Caps".to_string(),
            content: body,
            updated_at: 1000,
            tags: vec![],
        };
        let saved_id = storage.save_note("cap_test.md", &note).unwrap();

        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        );
        let req = SearchRequest {
            generation: 1,
            query: "target_keyword".to_string(),
            candidate_ids: vec![Arc::from(saved_id.as_str())].into_boxed_slice(),
        };
        let (tx, rx) = sync_channel(10);
        let gen_atomic = Arc::new(AtomicU64::new(1));

        run_search(&storage, &pool, &req, &gen_atomic, &tx);

        let mut hits = Vec::new();
        while let Ok(evt) = rx.try_recv() {
            let SearchEvent::Batch {
                hits: batch_hits, ..
            } = evt;
            hits.extend(batch_hits);
        }

        assert_eq!(hits.len(), 1);
        let note_hit = &hits[0];
        assert_eq!(note_hit.match_count, 300);
        assert_eq!(note_hit.lines.len(), 200);
        assert!(note_hit.truncated);
    }
}
