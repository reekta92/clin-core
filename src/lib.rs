//! Clin vault operations, document formats and background workers.
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod catalog;
pub mod config;
pub mod context;
pub mod frontmatter;
pub mod fsutil;
pub mod goals;
pub mod http;
pub mod local_state;
pub mod migration;
pub mod note_index;
pub mod notes;
pub mod operation;
pub mod paths;
pub mod search;
pub mod search_worker;
pub mod storage;
pub mod templates;
pub mod watcher;
pub mod markdown {
    pub(crate) mod rename_links;
    pub mod structure;
    pub mod todotxt;
}
pub mod outline {
    pub mod parse;
}
pub mod todo {
    pub mod document;
}
pub mod calendar {
    pub mod dav;
    pub mod ical;
    pub mod store;
}
pub mod bases {
    mod dates;
    pub mod edits;
    pub mod eval;
    pub mod export;
    pub mod expr;
    pub mod format;
    pub mod layout_options;
    pub mod query;
    mod regexp;
    pub mod value;
}

pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
