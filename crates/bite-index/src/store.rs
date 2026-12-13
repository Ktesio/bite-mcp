//! LanceDB-backed global entity index.
//!
//! One shared `entities` table for every app's searchable corpus. Rust owns
//! the store; the Swift helper only produces JSONL batches that get ingested
//! here (see docs/protocol.md — batch handoff).
//!
//! Privacy: the database lives in bite's own data dir, which is forced to
//! 0700 (see bite-core::fsops). Full-body FTS requires plaintext at index
//! time — the `content` column is omitted entirely when the store-body
//! posture is off (rebuild required after switching).

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// Use the arrow line re-exported by lancedb (`lancedb::arrow`) instead of
// declaring direct arrow-array/arrow-schema dependencies: lancedb's traits
// (Scannable, RecordBatchReader) are implemented only for ITS arrow version,
// so a direct dep that resolves to any other arrow release splits the crate
// graph in two and the store stops compiling (lancedb/lancedb#3575).
use lancedb::arrow::arrow_array::{
    builder::{BooleanBuilder, Int32Builder, Int64Builder, StringBuilder},
    Array, BooleanArray, Int64Array, RecordBatch, StringArray,
};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema, SchemaRef};
use lancedb::index::scalar::FullTextSearchQuery;
use lancedb::index::Index;
use lancedb::query::{ExecutableQuery, QueryBase};
use lancedb::Connection;
use serde::{Deserialize, Serialize};

/// One searchable entity. All app-specific semantics map onto these fields
/// (mail message / calendar event / contact / note / chat message).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Record {
    /// App namespace: "mail" | "calendar" | "reminders" | "contacts" | "notes" | "messages"
    pub app: String,
    /// App-native stable identifier (Mail message id, EK identifier, CN identifier, …)
    pub id: String,
    /// Owning account. Optional in the JSONL contract, but NORMALIZED to
    /// Some("") before dedup/merge (in-memory only): Mail ids are
    /// account-scoped, so the merge/dedup key is (app, account, id) and a
    /// NULL key value would never match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Mailbox / calendar / list / folder / chat
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Full body text. Omitted entirely when the store-body posture is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Participants: for mail `"sender, to1, to2, …"` (sender first, `", "`
    /// joined, capped at 20 addresses; rows indexed before recipient
    /// enrichment carry the sender only). Other apps use their natural
    /// participant list (e.g. event attendees).
    pub participants: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flagged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junk: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    /// App-specific extras as a JSON object string
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub text: Option<String>,
    pub app: Option<String>,
    pub container: Option<String>,
    pub account: Option<String>,
    pub read: Option<bool>,
    pub flagged: Option<bool>,
    pub junk: Option<bool>,
    pub completed: Option<bool>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub limit: usize,
    /// Case-insensitive substring match against participants. For mail the
    /// crawl now stores `"sender, to1, to2, …"` (to-recipient addresses
    /// appended since the recipient-enrichment change; rows indexed before
    /// it carry the sender only until a full reindex backfills them).
    /// Applied as `ILIKE '%…%'` with LIKE wildcards escaped, so the
    /// needle is always a literal substring.
    pub participant_contains: Option<String>,
    /// Case-insensitive substring match against title
    pub title_contains: Option<String>,
    /// Case-insensitive substring match against content
    pub content_contains: Option<String>,
    /// Filter-only queries normally pay a second `count_rows` scan so
    /// `total` is exact. Set to skip that scan; `total` then comes back
    /// `None` — the same shape full-text queries already return — and the
    /// caller saves one full filtered pass over the table. Callers that
    /// surface `total` or derive "are there more?" from it must keep this
    /// unset (the default).
    pub skip_exact_count: bool,
}

/// Columns `hits_from_stream` reads — the exact projection `search()`
/// requests. Keep in sync with the Hit reader: a column read there but
/// missing from this list silently degrades to a None/default Hit field.
const HIT_COLUMNS: &[&str] = &[
    "app",
    "id",
    "account",
    "container",
    "title",
    "content",
    "participants",
    "start_ms",
    "updated_ms",
    "read",
    "flagged",
    "junk",
    "completed",
];

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub app: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// First ~200 chars of content — full body via the app's get tool
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participants: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flagged: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub junk: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// Exact count when the query has no text component and
    /// `skip_exact_count` is unset (filter-only COUNT); null for FTS
    /// queries where only the requested page was materialized, and for
    /// any query where the caller skipped the count scan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IndexStats {
    pub total: usize,
    pub per_app: Vec<(String, usize)>,
    pub newest_updated_ms: Option<i64>,
    pub fts_indexed: bool,
    /// Mail's oldest `updated_ms`, from the same scan. For `coverage.mail`
    /// in `bite index status` to show whether the index reaches back to
    /// its horizon. Null with no Mail row that has a time.
    pub mail_oldest_updated_ms: Option<i64>,
    /// Mail's newest `updated_ms`, from the same scan. Null likewise.
    pub mail_newest_updated_ms: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("lancedb: {0}")]
    Lance(#[from] lancedb::Error),
    #[error("arrow: {0}")]
    Arrow(#[from] lancedb::arrow::arrow_schema::ArrowError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
    /// The store's own files could not be loaded at all: the storage
    /// library gave up on them with a panic, as it does on a manifest that
    /// is not one (see `EntityIndex::open`).
    #[error("the index store could not be loaded: {0}")]
    Corrupt(String),
}

/// Why `EntityIndex::open` failed, for the one caller that may act on it:
/// the resident indexer moves a corrupt store aside and starts an empty
/// one (dec-sp347e), and leaves the rest alone, since moving the store
/// would not help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOpenFailure {
    /// The store says something about its own contents that only a new
    /// store fixes: a manifest that is not one (the storage library's
    /// panic), cut short, or gone from a table that is listed, or a schema
    /// this build's own table cannot have.
    Corrupt,
    /// Anything else, unknown errors included: a permission, a lock another
    /// process holds, a full disk or a quota, a folder missing or not
    /// writable, a network volume gone, a system out of files or memory, a
    /// store a newer bite wrote. The same store may open once that is
    /// fixed, so it is left where it is.
    Environment,
}

/// The `io::ErrorKind`s that are about the place the store lives in, not
/// about what it holds. `NotFound` is among them: a file listed a moment
/// ago and gone now is a writer pruning beside this open, and a folder
/// that is not there is not the store's to fix.
fn io_kind_is_environment(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        kind,
        PermissionDenied
            | ReadOnlyFilesystem
            | StorageFull
            | QuotaExceeded
            | WouldBlock
            | ResourceBusy
            | OutOfMemory
            | Interrupted
            | TimedOut
            | NotFound
    )
}

/// The errnos that say the same where no `io::Error` survived the layers
/// above it, read from the `(os error N)` its text keeps, as macOS and
/// Linux number them: EPERM 1, EINTR 4, EIO 5, ENXIO 6, EAGAIN (35 / 11),
/// ENOMEM 12, EACCES 13, EBUSY 16, ENODEV 19, ENFILE 23, EMFILE 24,
/// ENOSPC 28, EROFS 30, ENOTCONN (57 / 107), ETIMEDOUT (60 / 110),
/// EHOSTDOWN (64 / 112), ENETDOWN (50 / 100), EDQUOT (69 / 122), ESTALE
/// (70 / 116) and ENOLCK (77 / 37). The table is a floor, not the rule:
/// an error it does not name is the environment as well.
const ENVIRONMENT_ERRNOS: [u32; 27] = [
    1, 4, 5, 6, 11, 12, 13, 16, 19, 23, 24, 28, 30, 35, 37, 50, 57, 60, 64, 69, 70, 77, 100, 107,
    110, 112, 116,
];

/// The words the same errnos print as, for an error that kept the words
/// and dropped the number.
const ENVIRONMENT_WORDS: [&str; 19] = [
    "permission denied",
    "operation not permitted",
    "no space left on device",
    "disk quota exceeded",
    "read-only file system",
    "resource temporarily unavailable",
    "resource busy",
    "too many open files",
    "cannot allocate memory",
    "stale file handle",
    "stale nfs file handle",
    "timed out",
    "i/o error",
    "input/output error",
    "device not configured",
    "no such device",
    "not connected",
    "host is down",
    "no locks available",
];

/// Words a store written by a newer bite (a newer storage library) is
/// refused with. Such a store is valid: a daemon about to step aside for
/// the newer bite must never move it.
const VERSION_SKEW_WORDS: [&str; 5] = [
    "cannot be read by this version",
    "upgrade",
    "newer version",
    "not supported",
    "unsupported",
];

/// What the storage library says, in its own words, about a file of the
/// store that is cut short: a manifest read past its end.
const TRUNCATED_WORDS: [&str; 3] = [
    "does not have sufficient data",
    "invalid range",
    // what a release build says of a manifest shorter than its footer (a
    // debug build panics on the same file and `open` reports that instead)
    "file size is too small",
];

/// Does `text` (lowercase) name an environment errno, by number or words?
fn text_names_environment(text: &str) -> bool {
    let by_number = text.split("os error ").skip(1).any(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits
            .parse::<u32>()
            .is_ok_and(|errno| ENVIRONMENT_ERRNOS.contains(&errno))
    });
    by_number || ENVIRONMENT_WORDS.iter().any(|words| text.contains(words))
}

/// Classify a failed `EntityIndex::open`. Corrupt only for what the store
/// says about its own contents, and only in the forms it is known to say
/// it: the storage library's panic on a manifest that is not one
/// (`IndexError::Corrupt`), a manifest cut short, a table that is listed
/// with no versions, a schema this build's own table cannot have.
/// Everything else is the environment and leaves the store alone, unknown
/// errors included: moving a store aside costs the whole index, and an
/// error nobody has seen yet is no reason to. Anything in the error's chain
/// that names the environment (an `io::Error` of such a kind or errno, or
/// text naming one) or a store a newer bite wrote wins over a marker.
pub fn classify_open_error(e: &IndexError) -> StoreOpenFailure {
    let mut text = String::new();
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = next {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            let errno = io.raw_os_error().and_then(|n| u32::try_from(n).ok());
            if io_kind_is_environment(io.kind())
                || errno.is_some_and(|n| ENVIRONMENT_ERRNOS.contains(&n))
            {
                return StoreOpenFailure::Environment;
            }
        }
        text.push_str(&err.to_string().to_lowercase());
        text.push('\n');
        next = err.source();
    }
    if text_names_environment(&text) || VERSION_SKEW_WORDS.iter().any(|w| text.contains(w)) {
        return StoreOpenFailure::Environment;
    }
    let says_corrupt = match e {
        IndexError::Corrupt(_) => true,
        IndexError::Lance(lancedb::Error::TableNotFound { .. } | lancedb::Error::Schema { .. }) => {
            true
        }
        IndexError::Lance(_) => TRUNCATED_WORDS.iter().any(|w| text.contains(w)),
        _ => false,
    };
    if says_corrupt {
        StoreOpenFailure::Corrupt
    } else {
        StoreOpenFailure::Environment
    }
}

/// The writer lock of the store at `dir` (`<dir>/.writer.lock`), taken
/// without waiting: what `EntityIndex::lock_writer` takes, for a caller
/// that holds no open store. The resident indexer takes it on a store that
/// cannot be opened before it moves the store aside, since the lock file
/// moves with the folder: a writer in another process that holds it is
/// left to finish (`LockError::Busy`).
pub fn lock_store_writer(dir: &Path) -> Result<WriteGuard, LockError> {
    let path = dir.join(".writer.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|_| LockError::Busy)?;
    bite_core::fsops::tighten_file(&path)?;
    Ok(WriteGuard { _file: file })
}

/// A panic's message, for the error it turns into.
fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_string())
}

/// Held only for the duration of a write. Multiple bite processes (MCP
/// sessions, CLI) may hold read access concurrently; this lock just
/// serializes writers and releases as soon as the write completes. The lock
/// belongs to the open lock file, not to a process: a writer in this same
/// process contends like any other.
pub struct WriteGuard {
    _file: std::fs::File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("an index write is in progress")]
    Busy,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl From<LockError> for IndexError {
    fn from(e: LockError) -> Self {
        match e {
            LockError::Busy => IndexError::Other(e.to_string()),
            LockError::Io(io) => IndexError::Io(io),
        }
    }
}

pub struct EntityIndex {
    dir: PathBuf,
    rt: tokio::runtime::Runtime,
    conn: Connection,
}

const TABLE: &str = "entities";

fn schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("app", DataType::Utf8, false),
        Field::new("id", DataType::Utf8, false),
        Field::new("account", DataType::Utf8, true),
        Field::new("container", DataType::Utf8, true),
        Field::new("title", DataType::Utf8, true),
        Field::new("content", DataType::Utf8, true),
        Field::new("participants", DataType::Utf8, true),
        Field::new("start_ms", DataType::Int64, true),
        Field::new("end_ms", DataType::Int64, true),
        Field::new("updated_ms", DataType::Int64, true),
        Field::new("read", DataType::Boolean, true),
        Field::new("flagged", DataType::Boolean, true),
        Field::new("junk", DataType::Boolean, true),
        Field::new("completed", DataType::Boolean, true),
        Field::new("priority", DataType::Int32, true),
        Field::new("props", DataType::Utf8, true),
        // title + "\n" + content — the FTS target (not user-facing)
        Field::new("search_text", DataType::Utf8, false),
    ]))
}

/// True when an error is the transient not-found of a scan whose pinned
/// table version was pruned mid-read by an eager `prune_versions`
/// (`index_forget` reclamation) — retryable on a fresh table handle.
/// The message must name a table-file path the prune can delete — a
/// `_versions/` manifest, a `/data/` fragment, an `_indices/` FTS index
/// fragment, a `_deletions/` deletion vector or a `_transactions/`
/// journal file: a bare "not found" is NOT enough — "Table 'entities'
/// was not found" (post-`index_wipe`), "column ... not found" (a bad
/// filter) and `_metadata/` paths must fail fast, not retry. `/data/`
/// is anchored so the `data/` inside `_metadata/` cannot match.
fn is_pruned_version_gone(e: &IndexError) -> bool {
    let msg = e.to_string().to_lowercase();
    let not_found = msg.contains("not found") || msg.contains("notfound");
    let names_table_file = msg.contains("_versions/")
        || msg.contains("/data/")
        || msg.contains("_indices/")
        || msg.contains("_deletions/")
        || msg.contains("_transactions/");
    not_found && names_table_file
}

/// Run `op`, retrying exactly once when it fails with the pruned-version
/// not-found above — the retry's fresh table handle pins the current
/// version. Any other error surfaces unchanged, and a second
/// pruned-version failure is returned rather than retried again.
fn with_pruned_version_retry<T>(
    mut op: impl FnMut() -> Result<T, IndexError>,
) -> Result<T, IndexError> {
    match op() {
        Err(e) if is_pruned_version_gone(&e) => op(),
        r => r,
    }
}

// Test-only seam pinning that the public read paths actually route
// through `with_pruned_version_retry` (see
// `read_paths_retry_through_the_wrapper`): when armed, the next read
// attempts fail with a synthetic pruned-version not-found BEFORE
// touching lancedb, and every read attempt is counted. (Plain comment:
// rustdoc does not document macro invocations, so `///` here is an
// unused-doc-comment error under `-D warnings`.)
#[cfg(test)]
thread_local! {
    static PRUNED_READ_INJECTIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static READ_ATTEMPTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_read_attempt() -> Option<IndexError> {
    READ_ATTEMPTS.with(|a| a.set(a.get() + 1));
    PRUNED_READ_INJECTIONS.with(|left| {
        if left.get() == 0 {
            None
        } else {
            left.set(left.get() - 1);
            Some(IndexError::Other(
                "Object at location /idx/entities.lance/_indices/9b2c7ad1-6f24-4f0e-9c0b-6b5a2d8e4f10/index.idx not found: No such file or directory (os error 2)"
                    .to_string(),
            ))
        }
    })
}

/// Single-quote escape for SQL filter literals.
pub fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

impl EntityIndex {
    /// Open (creating if needed). Does NOT take the writer lock — reads never
    /// block other bite processes; writers acquire the lock per operation.
    pub fn open(dir: &Path) -> Result<Self, IndexError> {
        bite_core::fsops::ensure_private_dir(dir)?;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir_str = dir.to_string_lossy().to_string();
        let conn = rt.block_on(async { lancedb::connect(dir_str.as_str()).execute().await })?;

        let index = Self {
            dir: dir.to_path_buf(),
            rt,
            conn,
        };
        index.rt.block_on(async { index.ensure_table().await })?;
        index.load_table()?;
        Ok(index)
    }

    /// Load the table's latest manifest once, so a store whose own files
    /// cannot be read fails here, at open, and not at the first query. A
    /// manifest that is not one makes the storage library panic, which is
    /// caught and reported as `IndexError::Corrupt`. A table listed and then
    /// gone (an `index wipe` beside this open drops and creates it again)
    /// is looked for once more.
    fn load_table(&self) -> Result<(), IndexError> {
        let attempt = || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.rt.block_on(async { self.table().await.map(|_| ()) })
            }))
            .unwrap_or_else(|panic| Err(IndexError::Corrupt(panic_text(panic.as_ref()))))
        };
        let mut tries = 0;
        loop {
            let loaded = match attempt() {
                Err(IndexError::Lance(lancedb::Error::TableNotFound { .. })) => {
                    self.rt.block_on(async { self.ensure_table().await })?;
                    attempt()
                }
                loaded => loaded,
            };
            // A table another process is creating right now is listed
            // before its first manifest is written, so for a moment it
            // reads as one that is broken. Only what would classify as
            // corrupt is looked at again, for about two seconds (a
            // release build gets there faster than a debug one, which is
            // how this showed up): a store that is truly broken stays
            // broken and reports it, and the environment's errors (a
            // permission, a full disk) return at once.
            match &loaded {
                Err(e)
                    if tries < Self::LOAD_RETRIES
                        && classify_open_error(e) == StoreOpenFailure::Corrupt =>
                {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                _ => return loaded,
            }
        }
    }

    /// How many times `load_table` looks again at a manifest that reads as
    /// broken, 100 ms apart.
    const LOAD_RETRIES: u32 = 20;

    /// Acquire the short-lived writer lock (non-blocking). Callers treat
    /// LockError::Busy as "skip this round, retry later".
    pub fn lock_writer(&self) -> Result<WriteGuard, LockError> {
        lock_store_writer(&self.dir)
    }

    /// Make sure the table is there. Two bite processes can reach a fresh
    /// data dir together, the indexer's first tick beside a first status
    /// call: whichever looks first finds no table, and whichever creates
    /// second is told it already exists. That is all this asks for, so it
    /// reads as success; any other refusal is reported.
    async fn ensure_table(&self) -> Result<(), IndexError> {
        let names = self.conn.table_names().execute().await?;
        if names.iter().any(|n| n == TABLE) {
            return Ok(());
        }
        let empty = RecordBatch::new_empty(schema());
        match self.conn.create_table(TABLE, vec![empty]).execute().await {
            Ok(_) => Ok(()),
            Err(lancedb::Error::TableAlreadyExists { .. }) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn table(&self) -> Result<lancedb::Table, IndexError> {
        Ok(self.conn.open_table(TABLE).execute().await?)
    }

    /// Upsert records keyed on (app, account, id). The account is part of
    /// the key because Mail message ids are ACCOUNT-scoped integers — two
    /// accounts holding id "4127" are two distinct messages, and the old
    /// (app, id) key silently collapsed cross-account mail. `account` is
    /// normalized to "" (never NULL) on write: NULL values in a merge key
    /// column never match, so a NULL-account row could never be upserted.
    /// Idempotent per batch — re-ingesting the same batch file is a no-op.
    /// (Legacy rows written under the old 2-column key have a NULL account,
    /// and merge-insert can never match a NULL key column against the
    /// normalized "" — so those rows persist alongside their re-ingested
    /// replacements until `index_wipe` removes them; no crawl rewrites
    /// them.)
    pub fn ingest(&self, records: &[Record]) -> Result<IngestStats, IndexError> {
        if records.is_empty() {
            return Ok(IngestStats::default());
        }
        self.rt.block_on(async {
            let table = self.table().await?;
            let mut updated_rows: usize = 0;
            for chunk in records.chunks(512) {
                let batch = record_batch(chunk)?;
                let reader = lancedb::arrow::arrow_array::RecordBatchIterator::new(
                    vec![Ok(batch)],
                    schema(),
                );
                let mut mi = table.merge_insert(&["app", "account", "id"]);
                mi.when_matched_update_all(None)
                    .when_not_matched_insert_all();
                let result = mi.execute(Box::new(reader)).await?;
                updated_rows += (result.num_updated_rows + result.num_inserted_rows) as usize;
            }
            // First-time FTS index creation once rows exist; afterwards the
            // control plane folds new rows in via `refresh_fts` once the
            // crawl settles (see bite-mcp index.rs refresh_fts_if_crawl_settled).
            if !self.has_fts().await? {
                self.create_fts().await?;
            }
            Ok(IngestStats {
                rows: updated_rows,
                fts_created_now: false,
            })
        })
    }

    /// Refresh indexes over current rows (adds unindexed rows to the FTS
    /// index; called after large ingests).
    pub fn refresh_fts(&self) -> Result<(), IndexError> {
        self.rt.block_on(async {
            use lancedb::table::OptimizeAction;
            let table = self.table().await?;
            table.optimize(OptimizeAction::All).await?;
            Ok(())
        })
    }

    async fn has_fts(&self) -> Result<bool, IndexError> {
        let table = self.table().await?;
        let indices = table.list_indices().await?;
        Ok(indices
            .iter()
            .any(|i| i.index_type == lancedb::index::IndexType::FTS))
    }

    async fn create_fts(&self) -> Result<(), IndexError> {
        let table = self.table().await?;
        table
            .create_index(&["search_text"], Index::FTS(Default::default()))
            .execute()
            .await?;
        Ok(())
    }

    /// Delete the rows with these `(app, account, id)` keys, the account
    /// already normalized (a missing one is `""`, as the write stores it).
    /// A key with no row is nothing to do. Returns how many rows went.
    /// Deletion vectors mask the rows in every read path at once, the
    /// full-text search included; the bytes go at the next compaction.
    pub fn remove_keys(&self, keys: &[(String, String, String)]) -> Result<usize, IndexError> {
        if keys.is_empty() {
            return Ok(0);
        }
        self.rt.block_on(async {
            let table = self.table().await?;
            let mut removed: usize = 0;
            // Bounded predicates: one OR'd clause per key, REMOVE_CHUNK keys
            // at a time. Each delete is its own Lance transaction, so a
            // large mass removal wants few, big ones (plain ORs of equalities).
            const REMOVE_CHUNK: usize = 2048;
            for chunk in keys.chunks(REMOVE_CHUNK) {
                let filter = chunk
                    .iter()
                    .map(|(app, account, id)| {
                        format!(
                            "(app = {} AND account = {} AND id = {})",
                            sql_str(app),
                            sql_str(account),
                            sql_str(id)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" OR ");
                removed += table.delete(filter.as_str()).await?.num_deleted_rows as usize;
            }
            Ok(removed)
        })
    }

    /// Remove rows matching a SQL filter (used for cache invalidation).
    pub fn delete_where(&self, filter: &str) -> Result<(), IndexError> {
        self.rt.block_on(async {
            let table = self.table().await?;
            table.delete(filter).await?;
            Ok(())
        })
    }

    /// Force-materialize every deletion vector: compaction with the
    /// materialize threshold pinned to zero. `refresh_fts`'s
    /// `optimize(All)` keeps lance's default threshold (10% of a fragment
    /// deleted), so a sparse purge — one mailbox out of a large index —
    /// stays soft-deleted: rows are masked in every query path but remain
    /// physically present in the data files. The `index_forget` path calls
    /// this so a purge reclaims the bytes at ANY deletion ratio.
    ///
    /// Scope warning: this is a TABLE-WIDE compaction — lance rewrites every
    /// fragment that carries a deletion vector, not just fragments the purge
    /// touched. Routine `merge_insert` re-ingests soft-delete old row
    /// versions, so on a long-lived index most older fragments carry a few
    /// deleted rows and one small purge rewrites large parts of the table
    /// while the caller holds the cross-process writer lock. Follow with
    /// [`Self::prune_versions`] to drop the pre-compaction files (and the
    /// replaced FTS index fragments) — compaction alone leaves the old
    /// versions, and with them the purged plaintext, on disk.
    pub fn compact_deletions(&self) -> Result<(), IndexError> {
        self.rt.block_on(async {
            use lancedb::table::{CompactionOptions, OptimizeAction};
            // Lance: "Setting to zero (or lower) will materialize deletions
            // for all fragments with deletions."
            let options = CompactionOptions {
                materialize_deletions_threshold: 0.0,
                ..Default::default()
            };
            let table = self.table().await?;
            table
                .optimize(OptimizeAction::Compact {
                    options,
                    remap_options: None,
                })
                .await?;
            Ok(())
        })
    }

    /// Rows soft-deleted via deletion vectors but still physically present
    /// in the data files — zero once compaction materializes them. Test
    /// surface for the in-crate purge-reclamation pins — compiled only
    /// under `cfg(test)`, so it never ships as public API.
    #[cfg(test)]
    fn soft_deleted_rows(&self) -> Result<usize, IndexError> {
        self.rt.block_on(async {
            let table = self.table().await?;
            // lancedb 0.41 dropped Table::count_deleted_rows; the same
            // figure now rides TableStatistics (populated from the
            // dataset-level count on every successful stats call).
            Ok(table.stats().await?.num_deleted_rows.unwrap_or(0))
        })
    }

    /// Drop old table versions and delete the files only they reference.
    ///
    /// Lance changes are additive: compaction writes new data files and a
    /// new manifest, but every PRE-compaction version still references the
    /// old fragments — which still hold the purged rows' plaintext — and
    /// those files stay on disk until the versions referencing them are
    /// pruned. The only other prune on the hot path (`refresh_fts`'
    /// `optimize(All)`) keeps lance's default `older_than` of 7 days, so
    /// without an eager prune a purge's bytes linger at least a week and
    /// longer if nothing else optimizes.
    ///
    /// `index_forget` calls this AFTER `compact_deletions` and
    /// `refresh_fts`, so one prune also drops the FTS index fragments the
    /// rebuild replaced.
    ///
    /// `delete_unverified` stays OFF deliberately. The purged plaintext
    /// lives in files referenced by PRE-compaction manifests — verified
    /// files — so the purge reclaims without it. Unverified files are
    /// exactly an in-flight writer's not-yet-committed fragments, and the
    /// writer flock does NOT rule them out (readers never take it, and a
    /// crashed writer's fragments outlive its lock):
    /// pruning them could delete an uncommitted ingest's files and leave
    /// the table pointing at missing data. Files a crashed writer leaves
    /// behind are swept by a later prune once they age past `older_than`.
    ///
    /// Concurrent readers: this prune deletes files that older table
    /// versions reference, so a read already pinned to such a version
    /// can fail with a transient not-found — `search`, `count` and
    /// `stats` each retry once through [`with_pruned_version_retry`]
    /// on a fresh table handle to cover that window.
    pub fn prune_versions(&self) -> Result<(), IndexError> {
        self.rt.block_on(async {
            use lancedb::table::OptimizeAction;
            let table = self.table().await?;
            table
                .optimize(OptimizeAction::Prune {
                    older_than: Some(chrono::Duration::zero()),
                    delete_unverified: Some(false),
                    error_if_tagged_old_versions: Some(false),
                })
                .await?;
            Ok(())
        })
    }

    /// Row count, optionally filtered. Retries once on the transient
    /// not-found of a scan whose table version an eager `prune_versions`
    /// (`index_forget` reclamation) deleted mid-read — see `search`.
    pub fn count(&self, filter: Option<&str>) -> Result<usize, IndexError> {
        with_pruned_version_retry(|| self.count_once(filter))
    }

    fn count_once(&self, filter: Option<&str>) -> Result<usize, IndexError> {
        #[cfg(test)]
        if let Some(e) = note_read_attempt() {
            return Err(e);
        }
        self.rt.block_on(async {
            let table = self.table().await?;
            Ok(table
                .count_rows(filter.as_ref().map(|f| f.to_string()))
                .await?)
        })
    }

    /// Search with optional full-text + scalar filters. `total` is exact for
    /// filter-only queries unless `skip_exact_count` is set (scan skipped,
    /// `None` returned); always `None` for FTS (page-capped).
    pub fn search(&self, q: &SearchQuery) -> Result<SearchResult, IndexError> {
        // An `index_forget` in this or another process prunes old table
        // versions eagerly (see `prune_versions`); a scan pinned to a
        // pruned version fails with a transient not-found. One retry —
        // `search_once` re-opens the table, pinning the current version —
        // covers that window. `count` and `stats` share the same retry:
        // every read path that pins a version survives the eager prune.
        with_pruned_version_retry(|| self.search_once(q))
    }

    fn search_once(&self, q: &SearchQuery) -> Result<SearchResult, IndexError> {
        #[cfg(test)]
        if let Some(e) = note_read_attempt() {
            return Err(e);
        }
        self.rt.block_on(async {
            let table = self.table().await?;
            let filter = filter_sql(q);

            let mut total = None;
            if q.text.is_none() && !q.skip_exact_count {
                total = Some(
                    table
                        .count_rows(filter.as_ref().map(|f| f.to_string()))
                        .await?,
                );
            }

            let mut builder = table.query();
            // Project only the Hit-consumed columns: `search_text`
            // duplicates title+content for the FTS index and `props` can
            // carry a large JSON blob — neither is read on this path, so
            // hauling them per hit wastes scan and IO.
            builder = builder.select(lancedb::query::Select::Columns(
                HIT_COLUMNS.iter().map(|c| c.to_string()).collect(),
            ));
            if let Some(f) = &filter {
                builder = builder.only_if(f.clone());
            }
            if let Some(text) = &q.text {
                builder = builder.full_text_search(
                    FullTextSearchQuery::new(text.clone())
                        .with_columns(&["search_text".to_string()])
                        .map_err(|e| IndexError::Other(e.to_string()))?,
                );
            } else {
                // Filter-only queries have no relevance ranking, so without
                // an explicit ordering the limit-N page was an arbitrary
                // scan-order subset — while both the CLI help and the
                // Apple-side `messages_search` document newest-first. Nulls
                // sink: rows without an updated_ms must never win a slot.
                // FTS queries deliberately stay unordered so BM25 relevance
                // outranks recency there.
                builder =
                    builder.order_by(Some(vec![lancedb::query::ColumnOrdering::desc_nulls_last(
                        "updated_ms".to_string(),
                    )]));
            }
            builder = builder.limit(q.limit.max(1));
            let stream = builder.execute().await?;
            let hits = hits_from_stream(stream).await?;
            Ok(SearchResult { hits, total })
        })
    }

    /// One-scan stats. Retries once on the transient not-found of a scan
    /// whose table version an eager `prune_versions` (`index_forget`
    /// reclamation) deleted mid-read — see `search`.
    pub fn stats(&self) -> Result<IndexStats, IndexError> {
        with_pruned_version_retry(|| self.stats_once())
    }

    fn stats_once(&self) -> Result<IndexStats, IndexError> {
        #[cfg(test)]
        if let Some(e) = note_read_attempt() {
            return Err(e);
        }
        self.rt.block_on(async {
            let table = self.table().await?;
            // One projected scan computes total, per-app counts and the
            // newest `updated_ms` together. The previous shape issued one
            // full-table `count_rows` per app plus an unfiltered total
            // (7 scans) and an ordered limit-1 lookup on top (8 queries).
            let stream = table
                .query()
                .select(lancedb::query::Select::Columns(vec![
                    "app".to_string(),
                    "updated_ms".to_string(),
                ]))
                .execute()
                .await?;
            use futures::StreamExt;
            let mut stream = stream;
            let mut counts: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut newest: Option<i64> = None;
            // Mail's span, from the same rows: its oldest and newest time.
            let mut mail_oldest: Option<i64> = None;
            let mut mail_newest: Option<i64> = None;
            while let Some(batch) = stream.next().await {
                let batch = batch.map_err(IndexError::from)?;
                // `app` is non-nullable Utf8 and `updated_ms` nullable Int64
                // in the schema; a column that is missing or mistyped means
                // the store is corrupt, not empty.
                let (Some(apps), Some(timestamps)) = (
                    batch
                        .column_by_name("app")
                        .and_then(|a| a.as_any().downcast_ref::<StringArray>()),
                    batch
                        .column_by_name("updated_ms")
                        .and_then(|a| a.as_any().downcast_ref::<Int64Array>()),
                ) else {
                    return Err(IndexError::Other(
                        "stats: app/updated_ms columns missing from scan".into(),
                    ));
                };
                for i in 0..batch.num_rows() {
                    let app = apps.value(i);
                    *counts.entry(app.to_string()).or_insert(0) += 1;
                    if !timestamps.is_null(i) {
                        // Nulls sink: rows without an updated_ms must never win.
                        let at = timestamps.value(i);
                        newest = newest.max(Some(at));
                        if app == "mail" {
                            mail_oldest = Some(mail_oldest.map_or(at, |oldest| oldest.min(at)));
                            mail_newest = mail_newest.max(Some(at));
                        }
                    }
                }
            }
            // Unknown app values still count toward `total`; per_app keeps
            // the fixed app order and omits zero-count apps.
            let total = counts.values().sum();
            let mut per_app = Vec::new();
            for app in [
                "mail",
                "calendar",
                "reminders",
                "contacts",
                "notes",
                "messages",
            ] {
                if let Some(n) = counts.get(app) {
                    per_app.push((app.to_string(), *n));
                }
            }
            let fts_indexed = self.has_fts().await?;
            Ok(IndexStats {
                total,
                per_app,
                newest_updated_ms: newest,
                fts_indexed,
                mail_oldest_updated_ms: mail_oldest,
                mail_newest_updated_ms: mail_newest,
            })
        })
    }

    /// Destroy all rows and indexes (the `index wipe` command). The store
    /// remains usable afterwards.
    pub fn wipe(&self) -> Result<(), IndexError> {
        let _guard = self.lock_writer()?;
        self.rt.block_on(async {
            let names = self.conn.table_names().execute().await?;
            if names.iter().any(|n| n == TABLE) {
                self.conn.drop_table(TABLE, &[]).await?;
            }
            self.ensure_table().await
        })
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct IngestStats {
    /// rows inserted or updated
    pub rows: usize,
    pub fts_created_now: bool,
}

fn filter_sql(q: &SearchQuery) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(app) = &q.app {
        parts.push(format!("app = {}", sql_str(app)));
    }
    if let Some(c) = &q.container {
        parts.push(format!("container = {}", sql_str(c)));
    }
    if let Some(a) = &q.account {
        parts.push(format!("account = {}", sql_str(a)));
    }
    if let Some(v) = q.read {
        parts.push(format!("read IS NOT NULL AND read = {v}"));
    }
    if let Some(v) = q.flagged {
        parts.push(format!("flagged IS NOT NULL AND flagged = {v}"));
    }
    if let Some(v) = q.junk {
        parts.push(format!("junk IS NOT NULL AND junk = {v}"));
    }
    if let Some(v) = q.completed {
        parts.push(format!("completed IS NOT NULL AND completed = {v}"));
    }
    if let Some(v) = q.since_ms {
        parts.push(format!("start_ms >= {v}"));
    }
    if let Some(v) = q.until_ms {
        parts.push(format!("start_ms < {v}"));
    }
    if let Some(needle) = &q.participant_contains {
        parts.push(contains_clause("participants", needle));
    }
    if let Some(needle) = &q.title_contains {
        parts.push(contains_clause("title", needle));
    }
    if let Some(needle) = &q.content_contains {
        parts.push(contains_clause("content", needle));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" AND "))
    }
}

/// Case-insensitive literal-substring predicate (ILIKE with LIKE wildcards
/// escaped), matching the live path's `lowercased().contains(needle)`.
/// NULL columns never match: a NULL title/participants/content row is
/// excluded, which is the same answer the live Mail path gives.
fn contains_clause(column: &str, needle: &str) -> String {
    // escape LIKE wildcards so a user needle containing % or _ stays literal
    let escaped = needle
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("{column} ILIKE {}", sql_str(&format!("%{escaped}%")))
}

fn record_batch(records: &[Record]) -> Result<RecordBatch, IndexError> {
    let schema = schema();
    let n = records.len();
    let mut app = StringBuilder::with_capacity(n, 128);
    let mut id = StringBuilder::with_capacity(n, 128);
    let mut account = StringBuilder::new();
    let mut container = StringBuilder::new();
    let mut title = StringBuilder::with_capacity(n, 256);
    let mut content = StringBuilder::with_capacity(n, 4096);
    let mut participants = StringBuilder::new();
    let mut start_ms = Int64Builder::with_capacity(n);
    let mut end_ms = Int64Builder::with_capacity(n);
    let mut updated_ms = Int64Builder::with_capacity(n);
    let mut read = BooleanBuilder::with_capacity(n);
    let mut flagged = BooleanBuilder::with_capacity(n);
    let mut junk = BooleanBuilder::with_capacity(n);
    let mut completed = BooleanBuilder::with_capacity(n);
    let mut priority = Int32Builder::with_capacity(n);
    let mut props = StringBuilder::with_capacity(n, 512);
    let mut search_text = StringBuilder::with_capacity(n, 4096);

    for r in records {
        app.append_value(&r.app);
        id.append_value(&r.id);
        // account normalized to "" (never NULL) at the write boundary:
        // merge-insert key columns must not carry NULLs (they never match)
        account.append_option(Some(r.account.as_deref().unwrap_or("")));
        container.append_option(r.container.as_deref());
        title.append_option(r.title.as_deref());
        content.append_option(r.content.as_deref());
        participants.append_option(r.participants.as_deref());
        start_ms.append_option(r.start_ms);
        end_ms.append_option(r.end_ms);
        updated_ms.append_option(r.updated_ms);
        read.append_option(r.read);
        flagged.append_option(r.flagged);
        junk.append_option(r.junk);
        completed.append_option(r.completed);
        priority.append_option(r.priority);
        props.append_option(r.props.as_deref());
        let mut st = r.title.clone().unwrap_or_default();
        if let Some(c) = &r.content {
            if !st.is_empty() {
                st.push('\n');
            }
            st.push_str(c);
        }
        search_text.append_value(st);
    }

    let batch = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(app.finish()),
            Arc::new(id.finish()),
            Arc::new(account.finish()),
            Arc::new(container.finish()),
            Arc::new(title.finish()),
            Arc::new(content.finish()),
            Arc::new(participants.finish()),
            Arc::new(start_ms.finish()),
            Arc::new(end_ms.finish()),
            Arc::new(updated_ms.finish()),
            Arc::new(read.finish()),
            Arc::new(flagged.finish()),
            Arc::new(junk.finish()),
            Arc::new(completed.finish()),
            Arc::new(priority.finish()),
            Arc::new(props.finish()),
            Arc::new(search_text.finish()),
        ],
    )?;
    Ok(batch)
}

async fn hits_from_stream(
    mut stream: lancedb::arrow::SendableRecordBatchStream,
) -> Result<Vec<Hit>, IndexError> {
    let mut hits = Vec::new();
    use futures::StreamExt;
    loop {
        let batch = match stream.next().await {
            Some(Ok(b)) => b,
            Some(Err(e)) => return Err(IndexError::from(e)),
            None => break,
        };
        {
            let n = batch.num_rows();
            let col = |name: &str| -> Option<&dyn Array> {
                batch
                    .schema()
                    .index_of(name)
                    .ok()
                    .map(|i| batch.column(i).as_ref())
            };
            let as_str = |name: &str, i: usize| -> Option<String> {
                col(name)
                    .and_then(|a| a.as_any().downcast_ref::<StringArray>())
                    .filter(|a| !a.is_null(i))
                    .map(|a| a.value(i).to_string())
            };
            let as_bool = |name: &str, i: usize| -> Option<bool> {
                col(name)
                    .and_then(|a| a.as_any().downcast_ref::<BooleanArray>())
                    .filter(|a| !a.is_null(i))
                    .map(|a| a.value(i))
            };
            let as_i64 = |name: &str, i: usize| -> Option<i64> {
                col(name)
                    .and_then(|a| a.as_any().downcast_ref::<Int64Array>())
                    .filter(|a| !a.is_null(i))
                    .map(|a| a.value(i))
            };
            for i in 0..n {
                let content = as_str("content", i);
                let snippet = content.as_ref().map(|c| {
                    let t = c.trim();
                    if t.chars().count() <= 200 {
                        t.to_string()
                    } else {
                        format!("{}…", t.chars().take(200).collect::<String>())
                    }
                });
                hits.push(Hit {
                    app: as_str("app", i).unwrap_or_default(),
                    id: as_str("id", i).unwrap_or_default(),
                    account: as_str("account", i),
                    container: as_str("container", i),
                    title: as_str("title", i),
                    snippet,
                    participants: as_str("participants", i),
                    start_ms: as_i64("start_ms", i),
                    updated_ms: as_i64("updated_ms", i),
                    read: as_bool("read", i),
                    flagged: as_bool("flagged", i),
                    junk: as_bool("junk", i),
                    completed: as_bool("completed", i),
                    score: None, // BM25 _score available via Select::Dynamic when needed
                });
            }
        }
    }
    Ok(hits)
}

/// One non-empty line of a JSONL batch that does not parse as a `Record`:
/// its 1-based line number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadLine {
    pub line: usize,
}

/// A JSONL batch split into the records its well-formed lines parse to and
/// the lines that failed, each in file order.
#[derive(Debug, Default)]
pub struct ParsedBatch {
    pub records: Vec<Record>,
    /// Beside `records`, one entry each: whether that line is a removal
    /// (`"removed": true`, dec-0zw4ws), whose record carries only the key
    /// (`app`, `account`, `id`) and deletes that row instead of writing it.
    pub removed: Vec<bool>,
    pub bad_lines: Vec<BadLine>,
}

/// Whether one line is a removal record (dec-0zw4ws): `Some(true)` for
/// `"removed": true`, `Some(false)` for no `removed` key or `false`, and
/// `None` when the key holds anything but a boolean (null included), which
/// makes the line malformed. Only a line that names the key at all pays the
/// second parse, and removal lines are a key and a flag.
fn removal_flag(line: &str) -> Option<bool> {
    if !line.contains("\"removed\"") {
        return Some(false);
    }
    let map = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(line).ok()?;
    match map.get("removed") {
        None => Some(false),
        Some(serde_json::Value::Bool(flag)) => Some(*flag),
        Some(_) => None,
    }
}

/// Parse each non-empty line of a JSONL batch file's text as one `Record`.
/// Both passes of `ingest_staged` read a batch through here, so they always
/// agree on which lines are records, which are removals and on what a
/// malformed line is.
///
/// A line that fails to parse is reported in `bad_lines` rather than failing
/// the whole batch: one malformed record must not cost the index every other
/// record of the batch it rides in. A removal must parse as a record too
/// (`app` and `id` strings), and a `removed` that is not a boolean is
/// malformed.
pub fn parse_jsonl_text(text: &str) -> ParsedBatch {
    let mut out = ParsedBatch::default();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match (serde_json::from_str::<Record>(line), removal_flag(line)) {
            (Ok(record), Some(removed)) => {
                out.records.push(record);
                out.removed.push(removed);
            }
            _ => out.bad_lines.push(BadLine { line: i + 1 }),
        }
    }
    out
}

/// Read and parse a JSONL batch file (one Record per line) written by a Swift
/// crawler. Fails only when the file cannot be read as a whole (missing,
/// unreadable, or not valid UTF-8).
pub fn parse_jsonl(path: &Path) -> Result<ParsedBatch, IndexError> {
    let text = std::fs::read_to_string(path)?;
    Ok(parse_jsonl_text(&text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn record(app: &str, id: &str, title: &str, content: &str, read: Option<bool>) -> Record {
        Record {
            app: app.into(),
            id: id.into(),
            account: Some("iCloud".into()),
            container: Some("INBOX".into()),
            title: Some(title.into()),
            content: Some(content.into()),
            participants: Some("a@b.c".into()),
            start_ms: Some(1_700_000_000_000),
            end_ms: None,
            updated_ms: Some(1_700_000_000_000),
            read,
            flagged: Some(false),
            junk: Some(false),
            completed: None,
            priority: None,
            props: None,
        }
    }

    /// Self-cleaning scratch dir (removed on drop — panics can't leak it).
    fn temp_dir(tag: &str) -> crate::test_support::ScratchDir {
        crate::test_support::scratch(&format!("bite-index-{tag}-"))
    }

    #[test]
    #[should_panic(expected = "boom")]
    fn panicking_test_cleans_up_its_temp_dir() {
        // Proves the Drop guard runs during panic unwind: after this test
        // (and any panicking sibling), no bite-index-* dir is left in $TMPDIR.
        let _dir = temp_dir("panic");
        panic!("boom");
    }

    /// The daemon's first tick and a first status call can reach a fresh
    /// data dir together. Whichever opens the store second is told the
    /// table already exists, and that has to read as success: it is what
    /// this asks for. Threads stand in for processes: each opens the
    /// store on its own, with nothing shared but the folder.
    #[test]
    fn opening_a_fresh_store_from_many_places_at_once_all_succeed() {
        let dir = temp_dir("race");
        let openers = 8;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(openers));
        let (tx, rx) = std::sync::mpsc::channel();
        let handles: Vec<_> = (0..openers)
            .map(|_| {
                let dir = dir.to_path_buf();
                let barrier = std::sync::Arc::clone(&barrier);
                let tx = tx.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let opened = EntityIndex::open(&dir);
                    tx.send(opened.as_ref().err().map(|e| e.to_string()))
                        .expect("report");
                    // Hold the handle until every opener is through, as
                    // processes that stay up would.
                    barrier.wait();
                    opened.map(|_| ())
                })
            })
            .collect();
        drop(tx);
        let failures: Vec<String> = (0..openers)
            .filter_map(|_| rx.recv().expect("every opener reports"))
            .collect();
        for handle in handles {
            handle.join().expect("opener").expect("opener succeeded");
        }
        assert!(
            failures.is_empty(),
            "{openers} openers of one fresh store; these failed: {failures:?}"
        );
    }

    /// int-gmrvvh#ac4: the indexer moves a store aside only when it is the
    /// store's own contents that cannot be read. A table of errors as the
    /// layers below hand them over: whatever names the environment, at any
    /// depth of the chain or only in its text, leaves the store alone, and
    /// so do a store a newer bite wrote and every error no marker names.
    #[test]
    fn an_open_failure_is_corrupt_only_when_the_store_says_so_about_itself() {
        use std::io::{Error as Io, ErrorKind};
        use StoreOpenFailure::{Corrupt, Environment};

        let boxed = |e: Io| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) };
        let other = |message: &str, source: Option<Box<dyn std::error::Error + Send + Sync>>| {
            IndexError::Lance(lancedb::Error::Other {
                message: message.to_string(),
                source,
            })
        };
        let cases: Vec<(&str, IndexError, StoreOpenFailure)> = vec![
            // the folder and the runtime: always the environment
            (
                "permission denied on the folder",
                IndexError::Io(Io::from(ErrorKind::PermissionDenied)),
                Environment,
            ),
            (
                "the store's path is a file",
                IndexError::Io(Io::from(ErrorKind::NotADirectory)),
                Environment,
            ),
            (
                "no threads for the runtime",
                IndexError::Io(Io::from(ErrorKind::Other)),
                Environment,
            ),
            (
                "the library cannot create the folder",
                IndexError::Lance(lancedb::Error::CreateDir {
                    path: "x".into(),
                    source: Io::from(ErrorKind::Other),
                }),
                Environment,
            ),
            (
                "a runtime error",
                IndexError::Lance(lancedb::Error::Runtime {
                    message: "worker gone".into(),
                }),
                Environment,
            ),
            (
                "a timeout",
                IndexError::Lance(lancedb::Error::Timeout {
                    message: "slow disk".into(),
                }),
                Environment,
            ),
            // an io::Error deep in the chain decides by its kind or errno
            (
                "a lock another process holds",
                other("cannot lock", Some(boxed(Io::from(ErrorKind::WouldBlock)))),
                Environment,
            ),
            (
                "a full disk",
                other("write", Some(boxed(Io::from(ErrorKind::StorageFull)))),
                Environment,
            ),
            (
                "a quota",
                other("write", Some(boxed(Io::from(ErrorKind::QuotaExceeded)))),
                Environment,
            ),
            (
                "a read-only volume",
                other(
                    "write",
                    Some(boxed(Io::from(ErrorKind::ReadOnlyFilesystem))),
                ),
                Environment,
            ),
            (
                "too many open files, by errno",
                other("open", Some(boxed(Io::from_raw_os_error(24)))),
                Environment,
            ),
            (
                "a file pruned beside the open",
                other("read", Some(boxed(Io::from(ErrorKind::NotFound)))),
                Environment,
            ),
            // only the text is left
            (
                "permission denied, as text",
                IndexError::Other("Unable to walk dir: Permission denied (os error 13)".into()),
                Environment,
            ),
            (
                "a full disk, as text",
                other("Generic LocalFileSystem error: (os error 28)", None),
                Environment,
            ),
            (
                "EPERM, as words",
                other("Operation not permitted", None),
                Environment,
            ),
            // the errnos and words a network volume, a full system or a
            // flaky disk gives, by number and by words
            (
                "a stale file handle, as text",
                other("read manifest: Stale NFS file handle (os error 70)", None),
                Environment,
            ),
            (
                "a timeout, as words",
                other("Operation timed out", None),
                Environment,
            ),
            (
                "an I/O error, as words",
                IndexError::Other("read: Input/output error".into()),
                Environment,
            ),
            (
                "a volume gone, by errno",
                other("open", Some(boxed(Io::from_raw_os_error(6)))),
                Environment,
            ),
            (
                "no locks available, by errno",
                other("lock", Some(boxed(Io::from_raw_os_error(77)))),
                Environment,
            ),
            // what the store says about itself
            (
                "a manifest that is not one",
                IndexError::Corrupt("attempt to subtract with overflow".into()),
                Corrupt,
            ),
            (
                "a table listed with no versions",
                IndexError::Lance(lancedb::Error::TableNotFound {
                    name: "entities".into(),
                    source: "Dataset at path index.lance/entities.lance was not found".into(),
                }),
                Corrupt,
            ),
            (
                "a schema this build's table cannot have",
                IndexError::Lance(lancedb::Error::Schema {
                    message: "field `title` mismatches the table".into(),
                }),
                Corrupt,
            ),
            (
                "a manifest cut short",
                other(
                    "does not have sufficient data, len: 3, bytes: b\"\\xf8\\0\\0\"",
                    None,
                ),
                Corrupt,
            ),
            (
                "a truncated file",
                other("Invalid range 0..2906 for object of size 2 bytes", None),
                Corrupt,
            ),
            // a store a newer bite wrote is valid: never moved
            (
                "a version this build cannot read",
                other(
                    "This dataset cannot be read by this version of Lance. Please upgrade Lance to read this dataset. Flags: 262144",
                    None,
                ),
                Environment,
            ),
            (
                "an unsupported manifest version",
                other("unsupported manifest version 9", None),
                Environment,
            ),
            (
                "a version this build cannot read, beside a truncation marker",
                other("invalid range: unsupported file version 3.0", None),
                Environment,
            ),
            // and whatever nobody has seen yet leaves the store alone
            (
                "a folder where a file should be",
                other("walk", Some(boxed(Io::from(ErrorKind::NotADirectory)))),
                Environment,
            ),
            (
                "an arrow mismatch, not the table's",
                IndexError::Other("arrow schema mismatch: expected Utf8".into()),
                Environment,
            ),
            (
                "an error nobody has seen",
                other("the object store said no", None),
                Environment,
            ),
            (
                "a JSON error",
                IndexError::Json(serde_json::from_str::<u8>("x").unwrap_err()),
                Environment,
            ),
        ];
        for (what, error, expected) in cases {
            assert_eq!(classify_open_error(&error), expected, "{what}: {error}");
        }
    }

    /// int-gmrvvh#ac4: the lock a store's folder is taken by, without an
    /// open store, is the one every writer takes: one held by a writer is
    /// busy, and free again once the writer lets go.
    #[test]
    fn the_store_writer_lock_without_a_store_is_the_writers_lock() {
        let dir = temp_dir("writer-lock");
        let idx = EntityIndex::open(&dir).expect("a store");
        let held = idx.lock_writer().expect("the writer's lock");
        assert!(matches!(lock_store_writer(&dir), Err(LockError::Busy)));
        drop(held);
        let taken = lock_store_writer(&dir).expect("free once the writer lets go");
        assert!(matches!(idx.lock_writer(), Err(LockError::Busy)));
        drop(taken);
    }

    /// Every file under `dir`, at any depth.
    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("read dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files
    }

    /// A store with two rows in it, written and closed.
    fn store_with_rows(dir: &Path) {
        let idx = EntityIndex::open(dir).expect("a fresh store");
        idx.ingest(&[
            record("mail", "1", "one", "first", None),
            record("mail", "2", "two", "second", None),
        ])
        .expect("rows");
    }

    /// int-gmrvvh#ac4: a real store whose own files are broken fails at
    /// `open` (not at the first query), and the classifier calls it
    /// corrupt: manifests overwritten with garbage, manifests cut short,
    /// and a table whose versions are gone.
    #[test]
    fn a_store_with_broken_files_fails_to_open_as_corrupt() {
        type Break = fn(&Path);
        let breaks: [(&str, Break); 7] = [
            ("manifests overwritten", |table| {
                for file in files_under(&table.join("_versions")) {
                    std::fs::write(file, b"not a manifest, not at all").expect("overwrite");
                }
            }),
            ("manifests cut short", |table| {
                for file in files_under(&table.join("_versions")) {
                    let whole = std::fs::read(&file).expect("manifest");
                    std::fs::write(&file, &whole[..whole.len().min(3)]).expect("truncate");
                }
            }),
            // the same files, broken in the other shapes a disk or a killed
            // writer leaves: empty, one byte, a few KiB of one byte, and a
            // manifest the length of a real one filled with noise
            ("manifests emptied", |table| {
                for file in files_under(&table.join("_versions")) {
                    std::fs::write(file, b"").expect("empty");
                }
            }),
            ("manifests one byte", |table| {
                for file in files_under(&table.join("_versions")) {
                    std::fs::write(file, b"\x00").expect("one byte");
                }
            }),
            ("manifests filled with one byte", |table| {
                for file in files_under(&table.join("_versions")) {
                    std::fs::write(file, vec![0xAB_u8; 4096]).expect("fill");
                }
            }),
            ("manifests as long as before, noise", |table| {
                for file in files_under(&table.join("_versions")) {
                    let len = std::fs::metadata(&file).expect("manifest").len() as usize;
                    let noise: Vec<u8> = (0..len)
                        .map(|i| (i.wrapping_mul(2_654_435_761) >> 7) as u8)
                        .collect();
                    std::fs::write(file, noise).expect("noise");
                }
            }),
            ("versions gone", |table| {
                std::fs::remove_dir_all(table.join("_versions")).expect("remove versions");
            }),
        ];
        for (what, break_it) in breaks {
            let dir = temp_dir("corrupt");
            store_with_rows(&dir);
            break_it(&dir.join("entities.lance"));
            let error = match EntityIndex::open(&dir) {
                Ok(_) => panic!("{what}: a broken store opened"),
                Err(e) => e,
            };
            assert_eq!(
                classify_open_error(&error),
                StoreOpenFailure::Corrupt,
                "{what}: {error}"
            );
        }
    }

    /// int-gmrvvh#ac4: a store the process may not read is the environment's
    /// to fix, not corrupt: the table's folder at mode 000. (Root reads it
    /// anyway, so the case cannot be made there.)
    #[test]
    fn a_store_this_process_may_not_read_fails_to_open_as_environment() {
        use std::os::unix::fs::MetadataExt;
        let dir = temp_dir("denied");
        // The scratch dir is this process's own: its owner is our uid.
        if std::fs::metadata(&dir).expect("scratch dir").uid() == 0 {
            eprintln!("skipped: root reads a folder at mode 000");
            return;
        }
        store_with_rows(&dir);
        let table = dir.join("entities.lance");
        std::fs::set_permissions(&table, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        // Put the mode back however the test ends, so the scratch dir can go.
        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            }
        }
        let _restore = Restore(table);
        let error = match EntityIndex::open(&dir) {
            Ok(_) => panic!("a store this process may not read opened"),
            Err(e) => e,
        };
        assert_eq!(
            classify_open_error(&error),
            StoreOpenFailure::Environment,
            "{error}"
        );
    }

    #[test]
    fn ingest_search_upsert_delete() {
        let dir = temp_dir("basic");
        let idx = EntityIndex::open(&dir).unwrap();

        idx.ingest(&[
            record(
                "mail",
                "m1",
                "Invoice from Acme",
                "your invoice for March is attached",
                Some(false),
            ),
            record("mail", "m2", "Hello", "plain greeting body", Some(true)),
            record("calendar", "c1", "Dentist", "appointment notes", None),
        ])
        .unwrap();

        // filter-only search: exact total
        let res = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                read: Some(false),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].title.as_deref(), Some("Invoice from Acme"));

        // full-text search hits body text
        let res = idx
            .search(&SearchQuery {
                text: Some("invoice".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(res.hits.iter().any(|h| h.id == "m1"), "fts should hit m1");

        // cross-app scope
        let res = idx
            .search(&SearchQuery {
                app: Some("calendar".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.hits[0].app, "calendar");

        // upsert: same (app, id) updates, does not duplicate
        idx.ingest(&[record(
            "mail",
            "m2",
            "Hello (edited)",
            "plain greeting body",
            Some(true),
        )])
        .unwrap();
        assert_eq!(idx.count(Some("app = 'mail'")).unwrap(), 2);
        let res = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(res
            .hits
            .iter()
            .any(|h| h.title.as_deref() == Some("Hello (edited)")));

        // delete_where for cache invalidation
        idx.delete_where("app = 'calendar'").unwrap();
        assert_eq!(idx.count(Some("app = 'calendar'")).unwrap(), 0);

        // stats
        let stats = idx.stats().unwrap();
        assert_eq!(stats.total, 2);
    }

    #[test]
    fn search_survives_eager_version_prune() {
        // `index_forget` reclamation prunes old table versions eagerly; a
        // scan pinned to a pruned version must not surface that as a hard
        // failure — `search` retries once on a fresh table handle.
        // Search → prune → search on the SAME EntityIndex pins the
        // contract end to end (the second search opens the post-prune
        // version and succeeds first try — the retry branch itself is
        // pinned by `with_pruned_version_retry_recovers_exactly_once`,
        // and the read-path wiring through the wrapper by
        // `read_paths_retry_through_the_wrapper`).
        let dir = temp_dir("prune-retry");
        let idx = EntityIndex::open(&dir).unwrap();
        idx.ingest(&[record(
            "mail",
            "m1",
            "Hello",
            "plain greeting body",
            Some(true),
        )])
        .unwrap();
        let q = SearchQuery {
            app: Some("mail".into()),
            limit: 10,
            ..Default::default()
        };
        let res = idx.search(&q).expect("search before prune");
        assert_eq!(res.hits.len(), 1);
        idx.prune_versions().expect("eager prune");
        let res = idx.search(&q).expect("search after eager prune");
        assert_eq!(res.hits.len(), 1, "the row must still be findable");
    }

    #[test]
    fn with_pruned_version_retry_recovers_exactly_once() {
        // The retry branch itself. The e2e test above opens the post-prune
        // version on its second search and succeeds first try, so it can
        // never prove the retry fires; this injects the pruned-version
        // error directly into the wrapped operation and pins all three
        // behaviors `search`/`count`/`stats` rely on: recover on the
        // second attempt, NO second retry after a repeat failure, and no
        // retry at all for unrelated errors.
        let pruned = || {
            IndexError::Other(
                "Object at location /idx/_versions/2.manifest not found: No such file or directory (os error 2)"
                    .to_string(),
            )
        };
        let mut calls = 0;
        let out = with_pruned_version_retry(|| {
            calls += 1;
            if calls == 1 {
                Err(pruned())
            } else {
                Ok(7usize)
            }
        })
        .expect("second attempt succeeds");
        assert_eq!(out, 7);
        assert_eq!(calls, 2, "exactly one retry");

        let mut calls = 0;
        let err = with_pruned_version_retry::<usize>(|| {
            calls += 1;
            Err(pruned())
        })
        .expect_err("a repeat pruned failure surfaces");
        assert!(is_pruned_version_gone(&err));
        assert_eq!(calls, 2, "never a third attempt");

        let mut calls = 0;
        let err = with_pruned_version_retry::<usize>(|| {
            calls += 1;
            Err(IndexError::Other(
                "arrow schema mismatch: expected Utf8".into(),
            ))
        })
        .expect_err("unrelated errors surface");
        assert!(!is_pruned_version_gone(&err));
        assert_eq!(calls, 1, "unrelated errors are not retried");
    }

    #[test]
    fn read_paths_retry_through_the_wrapper() {
        // Pins the WIRING, which the two tests around it cannot see:
        // `search_survives_eager_version_prune` opens the post-prune
        // version on its second search and succeeds first try, and the
        // helper test never touches a read path — so a read path that
        // stopped routing through `with_pruned_version_retry` would
        // still pass every other test. Here the first `_once` attempt
        // of each public read fails with the pruned-version not-found
        // BEFORE touching lancedb: the call must still succeed and must
        // have made exactly two attempts. Remove the wrapper from any
        // of the three read paths and the injected error surfaces here.
        let dir = temp_dir("prune-retry-wiring");
        let idx = EntityIndex::open(&dir).unwrap();
        idx.ingest(&[record(
            "mail",
            "m1",
            "Hello",
            "plain greeting body",
            Some(true),
        )])
        .unwrap();

        let arm = |failures: u32| {
            PRUNED_READ_INJECTIONS.with(|f| f.set(failures));
            READ_ATTEMPTS.with(|a| a.set(0));
        };
        let attempts = || READ_ATTEMPTS.with(|a| a.get());

        arm(1);
        let res = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                limit: 10,
                ..Default::default()
            })
            .expect("search must retry through the wrapper");
        assert_eq!(res.hits.len(), 1);
        assert_eq!(attempts(), 2, "one failed attempt + one retry");

        arm(1);
        assert_eq!(
            idx.count(Some("app = 'mail'"))
                .expect("count must retry through the wrapper"),
            1
        );
        assert_eq!(attempts(), 2, "one failed attempt + one retry");

        arm(1);
        assert_eq!(
            idx.stats()
                .expect("stats must retry through the wrapper")
                .total,
            1
        );
        assert_eq!(attempts(), 2, "one failed attempt + one retry");
    }

    #[test]
    fn is_pruned_version_gone_matches_pruned_scan_errors_only() {
        // object_store's NotFound wording, as surfaced by lance when a
        // scan pins a version whose files the eager prune deleted
        let gone = IndexError::Other(
            "Object at location /idx/_versions/2.manifest not found: No such file or directory (os error 2)"
                .to_string(),
        );
        assert!(
            is_pruned_version_gone(&gone),
            "a pruned-version not-found must be retried"
        );
        // an unrelated failure must NOT be retried — a retry storm on a
        // genuinely broken index hides the real error
        let other = IndexError::Other("arrow schema mismatch: expected Utf8".to_string());
        assert!(
            !is_pruned_version_gone(&other),
            "unrelated errors must not match the pruned-version retry"
        );
        // not-found wordings that are NOT a pruned version must fail fast
        // too: a wiped table (retrying re-creates nothing) and a bad
        // filter column
        let wiped = IndexError::Other("Table 'entities' was not found".to_string());
        assert!(
            !is_pruned_version_gone(&wiped),
            "a wiped table is not a pruned version"
        );
        let bad_filter = IndexError::Other("column bite.unknown not found".to_string());
        assert!(
            !is_pruned_version_gone(&bad_filter),
            "a bad filter column is not a pruned version"
        );
        // a pruned data fragment — the other table-file path shape — must
        // match just like the manifest case above
        let gone_fragment =
            IndexError::Other("Object at location /idx/data/9-abc.lance not found".to_string());
        assert!(
            is_pruned_version_gone(&gone_fragment),
            "a pruned fragment file is a pruned version"
        );
        // the eager prune also deletes rebuilt-away FTS index fragments
        // and pre-compaction deletion vectors — a scan pinned to such a
        // version fails on an `_indices/` or `_deletions/` path and must
        // retry just like the manifest/fragment cases above
        let gone_fts = IndexError::Other(
            "Object at location /idx/entities.lance/_indices/9b2c7ad1-6f24-4f0e-9c0b-6b5a2d8e4f10/index.idx not found"
                .to_string(),
        );
        assert!(
            is_pruned_version_gone(&gone_fts),
            "a pruned FTS index fragment is a pruned version"
        );
        let gone_deletions = IndexError::Other(
            "Object at location /idx/entities.lance/_deletions/9-abc.lance not found".to_string(),
        );
        assert!(
            is_pruned_version_gone(&gone_deletions),
            "a pruned deletion-vector file is a pruned version"
        );
        // `metadata/` CONTAINS the substring `data/` but is not a data
        // path — the `/data/` anchor keeps it from matching
        let metadata = IndexError::Other(
            "Object at location /idx/entities.lance/_metadata/stats.json not found".to_string(),
        );
        assert!(
            !is_pruned_version_gone(&metadata),
            "a metadata path is not a pruned data fragment"
        );
    }

    #[test]
    fn purge_compaction_materializes_sparse_deletions() {
        // A sparse purge (1 row in ~50, far below lance's default 10%
        // materialize threshold) must still leave the data files — the
        // index_forget retention promise cannot depend on the deletion
        // ratio. Pins the primitives forget() composes on the purge path:
        // delete_where -> compact_deletions -> refresh_fts.
        let dir = temp_dir("purge-sparse-compaction");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut rows: Vec<_> = (0..50)
            .map(|i| {
                record(
                    "mail",
                    &format!("live{i}"),
                    "Real",
                    "quarterly report attached",
                    Some(true),
                )
            })
            .collect();
        rows.push(record(
            "mail",
            "purged1",
            "Spam",
            "unique purge marker body",
            Some(false),
        ));
        idx.ingest(&rows).unwrap();

        idx.delete_where("id = 'purged1'").unwrap();
        // Discriminator: a fresh delete is SOFT — the live count already
        // excludes the row, but the bytes sit in a deletion vector. This
        // is exactly the state the default threshold would leave behind
        // indefinitely on a sparse purge.
        assert_eq!(idx.count(Some("id = 'purged1'")).unwrap(), 0);
        assert_eq!(idx.soft_deleted_rows().unwrap(), 1);

        // The purge path's forced compaction folds the deletion away at
        // any ratio; refresh_fts (as in forget()) then rebuilds FTS over
        // the compacted fragments.
        idx.compact_deletions().unwrap();
        idx.refresh_fts().unwrap();
        assert_eq!(
            idx.soft_deleted_rows().unwrap(),
            0,
            "purge compaction must materialize deletions below the default 10% threshold"
        );
        assert_eq!(idx.count(None).unwrap(), 50);
        assert_eq!(idx.count(Some("id = 'purged1'")).unwrap(), 0);
    }

    #[test]
    fn purge_prune_reclaims_old_version_files() {
        // Compaction alone leaves the PRE-compaction data files on disk:
        // every old table version still references them (time travel), and
        // lance prunes old versions only after 7 days by default. The
        // purge path's eager prune must delete those files NOW — the
        // on-disk bytes are the whole point of index_forget, and
        // soft_deleted_rows() reads only the LATEST manifest's deletion
        // vectors, so it passes while the purged plaintext still sits in
        // old fragments.
        use std::collections::HashSet;
        fn walk(root: &std::path::Path) -> HashSet<std::path::PathBuf> {
            let mut out = HashSet::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).unwrap() {
                    let e = e.unwrap();
                    if e.file_type().unwrap().is_dir() {
                        stack.push(e.path());
                    } else {
                        out.insert(e.path());
                    }
                }
            }
            out
        }

        let dir = temp_dir("purge-prune");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut rows: Vec<_> = (0..50)
            .map(|i| {
                record(
                    "mail",
                    &format!("live{i}"),
                    "Real",
                    "quarterly report attached",
                    Some(true),
                )
            })
            .collect();
        rows.push(record(
            "mail",
            "purged1",
            "Spam",
            "zqxpurgemarker",
            Some(false),
        ));
        idx.ingest(&rows).unwrap();

        // Positive control: the marker must be physically on disk BEFORE
        // the purge, or the absence assert after the prune proves nothing
        // (an encoding change that never wrote the marker raw would pass
        // vacuously). A single rare TOKEN, not a phrase: the FTS inverted
        // index stores tokens, so a phrase marker can vanish from the data
        // files while its terms linger in a rebuilt index's dictionary —
        // one token cannot hide that way.
        let marker = b"zqxpurgemarker";
        let pre_purge = walk(&dir);
        let marker_present = pre_purge.iter().any(|f| {
            let bytes = std::fs::read(f).unwrap();
            bytes.windows(marker.len()).any(|w| w == marker)
        });
        assert!(
            marker_present,
            "marker token must be on disk before the purge (positive control)"
        );

        idx.delete_where("id = 'purged1'").unwrap();
        idx.compact_deletions().unwrap();
        idx.refresh_fts().unwrap();
        assert_eq!(idx.soft_deleted_rows().unwrap(), 0);
        // Pre-prune state: compaction wrote new fragments, but the files
        // the old versions reference are all still here.
        let before = walk(&dir);
        idx.prune_versions().unwrap();
        let after = walk(&dir);
        let gone: Vec<_> = before.difference(&after).collect();
        assert!(
            !gone.is_empty(),
            "eager prune must delete the pre-compaction files — nothing disappeared"
        );
        // The purged plaintext is absent from EVERY file still on disk
        // (data fragments, manifests, FTS index/dictionary files alike).
        for f in &after {
            let bytes = std::fs::read(f).unwrap();
            assert!(
                !bytes.windows(marker.len()).any(|w| w == marker),
                "purge marker still on disk in {}",
                f.display()
            );
        }
        assert_eq!(idx.count(None).unwrap(), 50);
        assert_eq!(idx.count(Some("id = 'purged1'")).unwrap(), 0);
    }

    #[test]
    fn scoped_purge_deletes_only_scope_and_masks_fts() {
        // pins the primitives the index_forget tool composes: scoped count →
        // scoped delete → survivors intact → full-text no longer surfaces the
        // purged bodies (Lance deletion vectors mask deleted rows in every
        // query path, including FTS, before compaction even runs)
        let dir = temp_dir("scoped-purge");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut junk = record("mail", "j1", "Spam", "buy cheap widgets now", Some(false));
        junk.container = Some("Junk".into());
        let inbox = record(
            "mail",
            "m1",
            "Real",
            "quarterly report attached",
            Some(true),
        );
        let cal = record("calendar", "c1", "Standup", "daily sync", None);
        idx.ingest(&[junk, inbox, cal]).unwrap();

        let filter = "app = 'mail' AND container = 'Junk'";
        assert_eq!(idx.count(Some(filter)).unwrap(), 1, "preview count");
        idx.delete_where(filter).unwrap();
        // the compaction forget() folds in after a purge must run clean
        idx.refresh_fts().unwrap();

        assert_eq!(idx.count(Some(filter)).unwrap(), 0, "purged scope is empty");
        assert_eq!(
            idx.count(Some("app = 'mail'")).unwrap(),
            1,
            "sibling container survives"
        );
        assert_eq!(
            idx.count(Some("app = 'calendar'")).unwrap(),
            1,
            "other app survives"
        );

        let res = idx
            .search(&SearchQuery {
                text: Some("widgets".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(res.hits.is_empty(), "FTS must not surface purged bodies");
        let res = idx
            .search(&SearchQuery {
                text: Some("quarterly".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 1, "surviving rows stay searchable");
    }

    #[test]
    fn stats_newest_updated_ms_is_max_not_scan_order() {
        // regression: the limit-1 `updated_ms` query had no ORDER BY, so
        // `newest_updated_ms` echoed whichever row the scan happened to
        // return first (oldest here, by insertion order) instead of the max
        let dir = temp_dir("stats-ordering");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut oldest = record("mail", "m1", "first", "oldest body", Some(true));
        oldest.updated_ms = Some(1_700_000_000_000);
        let mut middle = record("mail", "m2", "second", "middle body", Some(true));
        middle.updated_ms = Some(1_700_000_100_000);
        let mut no_timestamp = record("notes", "n1", "null", "no updated_ms", None);
        no_timestamp.updated_ms = None;
        let mut newest = record("mail", "m3", "third", "newest body", Some(false));
        newest.updated_ms = Some(1_700_000_200_000);
        // ingest oldest-first so scan order ≠ max
        idx.ingest(&[oldest, middle, no_timestamp, newest]).unwrap();

        let stats = idx.stats().unwrap();
        assert_eq!(stats.total, 4);
        assert_eq!(
            stats.newest_updated_ms,
            Some(1_700_000_200_000),
            "newest_updated_ms must be the max updated_ms, not an arbitrary row"
        );
    }

    #[test]
    fn stats_single_scan_contract_total_per_app_newest() {
        // stats() computes everything in one projected scan now; pin the
        // observable contract: total counts every row (unknown app values
        // included), per_app keeps the fixed app order and omits zero-count
        // apps, and newest skips rows without an updated_ms.
        let dir = temp_dir("stats-single-scan");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut older = record("mail", "m1", "one", "body one", Some(true));
        older.updated_ms = Some(1_700_000_050_000);
        let mut no_timestamp = record("mail", "m2", "two", "body two", None);
        no_timestamp.updated_ms = None;
        let mut newest = record("notes", "n1", "note", "note body", None);
        newest.updated_ms = Some(1_700_000_150_000);
        let mut unknown_app = record("future-app", "x1", "mystery", "??", None);
        unknown_app.updated_ms = Some(9);
        idx.ingest(&[older, no_timestamp, newest, unknown_app])
            .unwrap();

        let stats = idx.stats().unwrap();
        assert_eq!(stats.total, 4, "unknown app values count toward total");
        assert_eq!(
            stats.per_app,
            vec![("mail".to_string(), 2), ("notes".to_string(), 1)],
            "per_app keeps fixed order, skips zero-count and unknown apps"
        );
        assert_eq!(stats.newest_updated_ms, Some(1_700_000_150_000));
    }

    #[test]
    fn stats_track_mails_span_and_only_mails() {
        // int-6e1r07#ac2: `coverage.mail` shows Mail's newest indexed time
        // against the horizon, and the oldest says whether the index
        // reaches back that far. Both come from the one stats scan, and
        // rows of other apps, however new, do not move them.
        let dir = temp_dir("stats-mail-span");
        let idx = EntityIndex::open(&dir).unwrap();

        let mut oldest = record("mail", "m1", "old", "old body", Some(true));
        oldest.updated_ms = Some(1_700_000_000_000);
        let mut no_time = record("mail", "m2", "no time", "no updated_ms", None);
        no_time.updated_ms = None;
        let mut newest = record("mail", "m3", "new", "new body", Some(false));
        newest.updated_ms = Some(1_700_000_200_000);
        let mut later_event = record("calendar", "c1", "later", "not mail", None);
        later_event.updated_ms = Some(1_800_000_000_000);
        idx.ingest(&[no_time, oldest, later_event, newest]).unwrap();

        let stats = idx.stats().unwrap();
        assert_eq!(stats.mail_oldest_updated_ms, Some(1_700_000_000_000));
        assert_eq!(stats.mail_newest_updated_ms, Some(1_700_000_200_000));
        // the newest over every app is still the event's
        assert_eq!(stats.newest_updated_ms, Some(1_800_000_000_000));
    }

    #[test]
    fn stats_mail_span_is_null_without_a_mail_row_that_has_a_time() {
        let dir = temp_dir("stats-mail-span-empty");
        let idx = EntityIndex::open(&dir).unwrap();
        let stats = idx.stats().unwrap();
        assert_eq!(stats.mail_oldest_updated_ms, None);
        assert_eq!(stats.mail_newest_updated_ms, None);

        let mut no_time = record("mail", "m1", "no time", "no updated_ms", None);
        no_time.updated_ms = None;
        idx.ingest(&[no_time]).unwrap();
        let stats = idx.stats().unwrap();
        assert_eq!(stats.per_app, vec![("mail".to_string(), 1)]);
        assert_eq!(stats.mail_oldest_updated_ms, None);
        assert_eq!(stats.mail_newest_updated_ms, None);
    }

    #[test]
    fn search_contains_filters_apply() {
        // regression: *_contains used to be declared on SearchQuery but never
        // reached filter_sql — subject/body/from/to filters were silently
        // ignored by every index-backed search
        let dir = temp_dir("contains");
        let idx = EntityIndex::open(&dir).unwrap();
        let mut rec = record(
            "mail",
            "m1",
            "Invoice from Acme",
            "please pay soon",
            Some(false),
        );
        rec.participants = Some("billing@acme.example".into());
        let mut rec2 = record("mail", "m2", "Hello", "greeting body", Some(true));
        rec2.participants = Some("friend@elsewhere.example".into());
        // m3: NULL participants/title-adjacent shape — must never match
        let mut rec3 = record("mail", "m3", "No participants here", "some body", None);
        rec3.participants = None;
        idx.ingest(&[rec, rec2, rec3]).unwrap();

        // case-insensitive title substring
        let res = idx
            .search(&SearchQuery {
                title_contains: Some("INVOICE".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m1");

        // participants substring (the `from` filter at the MCP boundary)
        let res = idx
            .search(&SearchQuery {
                participant_contains: Some("acme.example".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m1");

        // content substring (the `body` filter)
        let res = idx
            .search(&SearchQuery {
                content_contains: Some("greeting".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m2");

        // combining with a scalar filter still applies both
        let res = idx
            .search(&SearchQuery {
                participant_contains: Some("example".into()),
                read: Some(true),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m2");

        // no match → empty, not everything
        let res = idx
            .search(&SearchQuery {
                title_contains: Some("nonexistent".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(0));
        assert!(res.hits.is_empty());
    }

    #[test]
    fn search_contains_needles_with_like_wildcards_stay_literal() {
        // a needle containing % or _ must not widen into a LIKE pattern
        let dir = temp_dir("contains-wildcard");
        let idx = EntityIndex::open(&dir).unwrap();
        let mut rec = record("mail", "m1", "100% done_report", "body", Some(false));
        rec.participants = Some("a_b@c.example".into());
        let mut rec2 = record("mail", "m2", "plain title", "body", Some(false));
        rec2.participants = Some("axb@c.example".into());
        idx.ingest(&[rec, rec2]).unwrap();

        // literal "_" must NOT match both a_b and axb
        let res = idx
            .search(&SearchQuery {
                participant_contains: Some("a_b@".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m1");

        // literal "%" must not act as a wildcard
        let res = idx
            .search(&SearchQuery {
                title_contains: Some("100%".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(1));
        assert_eq!(res.hits[0].id, "m1");
    }

    #[test]
    fn search_filter_only_returns_newest_first() {
        // regression: filter-only queries had no ORDER BY, so a limit-N page
        // was an arbitrary scan-order subset — the CLI help and the
        // Apple-side `messages_search` both document newest-first
        let dir = temp_dir("filter-order");
        let idx = EntityIndex::open(&dir).unwrap();
        // ingest in shuffled order so physical/scan order ≠ recency order
        let stamps: [(&str, Option<i64>); 5] = [
            ("m3", Some(3_000)),
            ("m1", Some(1_000)),
            ("m4", None), // no updated_ms — must sink below every stamped row
            ("m5", Some(5_000)),
            ("m2", Some(2_000)),
        ];
        let recs: Vec<Record> = stamps
            .iter()
            .map(|(id, updated)| {
                let mut r = record("mail", id, "title", "content", Some(false));
                r.updated_ms = *updated;
                r
            })
            .collect();
        idx.ingest(&recs).unwrap();

        // limit below the row count: exactly the newest 3, descending
        let res = idx
            .search(&SearchQuery {
                limit: 3,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, Some(5));
        let ids: Vec<&str> = res.hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["m5", "m3", "m2"]);
        // the unstamped row never wins a slot while stamped rows exist
        assert!(!ids.contains(&"m4"));
    }

    #[test]
    fn search_fts_stays_relevance_ordered_not_newest_first() {
        // the ordering above must not leak into the FTS path: BM25 relevance
        // outranks recency there. m_old repeats the needle far more densely
        // (clearly higher score) but is the OLDEST row — if the order_by had
        // leaked into FTS, m_new would come first.
        let dir = temp_dir("fts-order");
        let idx = EntityIndex::open(&dir).unwrap();
        let mut old = record(
            "mail",
            "m_old",
            "alpha alpha alpha",
            "alpha alpha alpha",
            Some(false),
        );
        old.updated_ms = Some(1_000);
        let mut new = record("mail", "m_new", "beta gamma", "alpha", Some(false));
        new.updated_ms = Some(9_000);
        idx.ingest(&[old, new]).unwrap();

        let res = idx
            .search(&SearchQuery {
                text: Some("alpha".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 2);
        assert_eq!(res.hits[0].id, "m_old");
    }

    #[test]
    fn search_skip_exact_count_returns_none_total_for_filter_queries() {
        // `skip_exact_count` trades the exact `total` (a second full
        // filtered COUNT scan) for latency: total comes back None while
        // the hits themselves are identical. The default stays exact.
        let dir = temp_dir("skip-count");
        let idx = EntityIndex::open(&dir).unwrap();
        idx.ingest(&[
            record("mail", "m1", "Invoice", "pay me", Some(false)),
            record("mail", "m2", "Hello", "hi there", Some(true)),
            record("notes", "n1", "Note", "remember", None),
        ])
        .unwrap();

        // default: filter-only query pays the count scan → exact total
        let exact = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(exact.total, Some(2));
        assert_eq!(exact.hits.len(), 2);

        // skipped: same hits, no count scan → total is None
        let skipped = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                limit: 10,
                skip_exact_count: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(skipped.total, None);
        // (row order is not this test's subject — with newest-first ordering
        // both rows have no updated_ms, so compare the SET of hits)
        let mut got: Vec<_> = skipped.hits.iter().map(|h| h.id.clone()).collect();
        let mut want: Vec<_> = exact.hits.iter().map(|h| h.id.clone()).collect();
        got.sort();
        want.sort();
        assert_eq!(
            got, want,
            "skipping the count must not change the returned page"
        );

        // limit still applies with the count skipped
        let page = idx
            .search(&SearchQuery {
                app: Some("mail".into()),
                limit: 1,
                skip_exact_count: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, None);
        assert_eq!(page.hits.len(), 1);
    }

    #[test]
    fn fts_sees_rows_added_after_index_creation() {
        let dir = temp_dir("fts");
        let idx = EntityIndex::open(&dir).unwrap();
        idx.ingest(&[record(
            "mail",
            "a1",
            "first",
            "original body text",
            Some(true),
        )])
        .unwrap();
        idx.refresh_fts().unwrap();

        // new rows arriving after the FTS index was built must still be found
        idx.ingest(&[record(
            "mail",
            "a2",
            "second",
            "zebra unicorn query term",
            Some(false),
        )])
        .unwrap();

        let res = idx
            .search(&SearchQuery {
                text: Some("zebra".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(
            res.hits.iter().any(|h| h.id == "a2"),
            "FTS must see rows added after index creation"
        );
    }

    #[test]
    fn jsonl_ingest_and_wipe() {
        let dir = temp_dir("jsonl");
        let idx = EntityIndex::open(&dir).unwrap();
        let batch = dir.join("batch-1.jsonl");
        let line1 =
            serde_json::to_string(&record("notes", "n1", "Groceries", "milk eggs", None)).unwrap();
        let line2 =
            serde_json::to_string(&record("notes", "n2", "Ideas", "startup idea: bite", None))
                .unwrap();
        std::fs::write(&batch, format!("{line1}\n{line2}\n")).unwrap();

        let parsed = parse_jsonl(&batch).unwrap();
        assert!(parsed.bad_lines.is_empty());
        idx.ingest(&parsed.records).unwrap();
        assert_eq!(idx.count(Some("app = 'notes'")).unwrap(), 2);

        // A line that fails to parse is reported by line number, not fatal:
        // line 1 parses, 2 is blank, 3 is torn, 4 is whitespace only, 5
        // parses. Blank lines are neither records nor malformed.
        let torn = format!("{line1}\n\n{{\"app\": \"mail\", \"id\": \"tor\n   \n{line2}\n");
        let parsed = parse_jsonl_text(&torn);
        assert_eq!(parsed.records.len(), 2);
        assert_eq!(parsed.records[1].id, "n2");
        assert_eq!(parsed.bad_lines, vec![BadLine { line: 3 }]);

        idx.wipe().unwrap();
        assert_eq!(idx.count(None).unwrap(), 0);
    }

    #[test]
    fn dir_is_private() {
        let dir = temp_dir("perm");
        let idx = EntityIndex::open(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        drop(idx);
    }

    #[test]
    fn search_projection_populates_all_hit_fields() {
        // The search() projection must carry every column hits_from_stream
        // reads: a column dropped from HIT_COLUMNS silently degrades to a
        // None/default Hit field (the reader resolves columns via
        // index_of().ok()). Pin both the filter-only and the FTS path —
        // FTS matches on the indexed search_text but must still return the
        // Hit-consumed columns under a Columns projection.
        let dir = temp_dir("projection");
        let idx = EntityIndex::open(&dir).unwrap();
        // 300 chars: exercises the >200-char snippet truncation, which
        // needs `content` present in the projection.
        let long = "needle word ".repeat(25);
        let mut r = record("mail", "m1", "a title", &long, Some(true));
        r.account = Some("acct".into());
        r.container = Some("INBOX/Sub".into());
        r.participants = Some("x@y.z".into());
        r.start_ms = Some(11);
        r.updated_ms = Some(22);
        r.flagged = Some(true);
        r.junk = Some(false);
        r.completed = Some(false);
        idx.ingest(&[r]).unwrap();

        let check = |h: &Hit| {
            assert_eq!(h.app, "mail");
            assert_eq!(h.id, "m1");
            assert_eq!(h.account.as_deref(), Some("acct"));
            assert_eq!(h.container.as_deref(), Some("INBOX/Sub"));
            assert_eq!(h.title.as_deref(), Some("a title"));
            assert_eq!(h.participants.as_deref(), Some("x@y.z"));
            assert_eq!(h.start_ms, Some(11));
            assert_eq!(h.updated_ms, Some(22));
            assert_eq!(h.read, Some(true));
            assert_eq!(h.flagged, Some(true));
            assert_eq!(h.junk, Some(false));
            assert_eq!(h.completed, Some(false));
            let s = h.snippet.as_deref().expect("snippet needs content column");
            assert_eq!(s.chars().count(), 201, "200 chars + ellipsis");
            assert!(s.ends_with('…'));
            assert!(s.starts_with("needle"));
        };

        // filter-only path
        let res = idx
            .search(&SearchQuery {
                limit: 5,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 1);
        check(&res.hits[0]);

        // FTS path: match on the indexed search_text (title + content)
        let res = idx
            .search(&SearchQuery {
                text: Some("needle".into()),
                limit: 5,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.hits.len(), 1, "fts must match under projection");
        check(&res.hits[0]);
    }
}
