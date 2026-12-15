//! Entity-index integration for the control plane: the LanceDB store, the
//! staged-batch ingester, the local (non-helper) index tools, and the
//! index-backed fast path for Mail search.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use std::os::unix::process::CommandExt;

use bite_bridge::BridgeError;
use bite_core::error::cli_error;
use bite_core::BiteError;
use serde_json::{json, Value};

use crate::helper::BridgeHandle;

static INDEX: Mutex<Option<Arc<bite_index::EntityIndex>>> = Mutex::new(None);
/// The lazy path's clocks in this process (see `lazy_spawn_due`).
static LAZY: LazyClocks = LazyClocks {
    last_call_ms: AtomicU64::new(0),
    last_probe_ms: AtomicU64::new(0),
};
/// Epoch-ms of the last opportunistic auto-ingest attempt.
static LAST_AUTO_INGEST_MS: AtomicU64 = AtomicU64::new(0);
/// Set while `ingest_pending` runs its own (reporting) ingest, so the
/// opportunistic pass inside `with_index` stands down and lets it report.
static IN_INGEST_PENDING: AtomicBool = AtomicBool::new(false);

/// Minimum gap between opportunistic auto-ingest attempts per process.
pub(crate) const AUTO_INGEST_THROTTLE_MS: u64 = 30_000;

/// TTL for the cached crawler-liveness verdict on READ-ONLY paths. Two mail
/// tool calls within this window pay at most one kill+ps probe.
const CRAWLER_LIVENESS_TTL_MS: u64 = 5_000;

/// A cached alive verdict: the pidfile TEXT it was computed from (a
/// rewritten pidfile means a new worker — the cache must miss), the pid it
/// vouches for, and when it was taken.
pub(crate) struct LivenessHit {
    pub(crate) key: String,
    pub(crate) pid: i32,
    pub(crate) at_ms: u64,
}

static LIVENESS_CACHE: Mutex<Option<LivenessHit>> = Mutex::new(None);

/// TTL for the cached `crawl-state.json` read on the READ-ONLY FTS gate.
/// `with_index` runs `refresh_fts_after_settled_crawl` on every index tool
/// call, so the hot path re-reads (and, while a crawl is mid-flight and the
/// text differs from the fold marker, re-parses) the crawl state once per
/// call; the cached verdict carries the parsed `state` too, so a hit skips
/// both. The gate needs only second-level freshness — a stale verdict
/// delays the post-settle FTS fold by one TTL at most, and unindexed rows
/// stay searchable meanwhile.
const CRAWL_STATE_READ_TTL_MS: u64 = 5_000;

/// A cached crawl-state read: the raw text (None = no readable crawl
/// state; that verdict is cached too — absence can only change by a crawl
/// settling, which the TTL expiry re-reads within seconds), the `state`
/// field parsed from that text (a hit serves it, skipping the JSON
/// re-parse), and when it was taken. No path key: `data_dir()` cannot
/// change within a process, so the entry is simply process-wide.
struct CrawlStateHit {
    raw: Option<String>,
    state: String,
    at_ms: u64,
}

static CRAWL_STATE_CACHE: Mutex<Option<CrawlStateHit>> = Mutex::new(None);

/// Last background index failures (auto-ingest, post-crawl FTS refresh).
/// Those paths deliberately never fail the tool call that carried them —
/// without this record the failure is visible only on this process's
/// stderr. `index_status` surfaces the tail as `last_errors`. The list is
/// process-local and never written to disk: a restarted server starts
/// with an empty list, whatever the previous process recorded.
static LAST_INDEX_ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Cap so a repeating failure can't grow the status payload unboundedly.
const LAST_ERRORS_MAX: usize = 8;

/// `last_errors` prefix of the malformed-line skip note — the note finds
/// its own previous entry by it, so it can replace that entry.
const SKIPPED_NOTE_PREFIX: &str = "ingest: skipped ";

/// Malformed lines skipped by staged ingests since THIS process started:
/// the running total the skip note carries.
static SKIPPED_MALFORMED_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Durable record of the malformed lines skipped at ingest:
/// `ingest-stats.json` in the private data dir (0600 via `write_private`).
/// The `last_errors` note dies with the server process while the skipped
/// records stay missing from the index — this is the trace that survives a
/// restart: how many lines, over how many ingests, when the last one was,
/// and WHERE (batch file basenames with line numbers, never line content).
/// `index_wipe` deletes it. A global `bite index rebuild --full` resets it
/// once that rebuild has FINISHED (the whole corpus is re-crawled and
/// re-counted): it marks the record when it starts, and the old entries go
/// only when the crawl state shows a crawl that began after the mark done
/// (`SkipRecord::settled`) — a rebuild that is cancelled or crashes before
/// then leaves them, the lines they name still being missing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct SkipRecord {
    version: u32,
    skipped_malformed_total: usize,
    skipping_ingests: usize,
    /// Epoch ms of the most recent skip; 0 = none.
    last_skip_ms: u64,
    /// Newest-last, capped at `SKIP_RECORD_RECENT_MAX`.
    recent: Vec<SkippedBatch>,
    /// Sticky: a pass's skips could not be written down at some point, so
    /// `skipped_malformed_total` is a lower bound from then on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    skipped_malformed_total_incomplete: bool,
    /// A global full rebuild has started and its end has not been seen yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_reset: Option<PendingReset>,
}

/// The reset a global full rebuild asked for and has not yet made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PendingReset {
    /// Epoch ms taken BEFORE the rebuild's crawler was spawned: any crawl
    /// that spawn starts stamps its Mail watermark at or after it, and any
    /// crawl that ended earlier stamped one before it.
    since_ms: u64,
    /// What the record held when the mark was made: the part the finished
    /// rebuild replaces. Everything folded in afterwards is the rebuild's own.
    carried_total: usize,
    carried_ingests: usize,
    /// A pass was lost since the mark, so the recount is a lower bound too.
    #[serde(default)]
    lost_since: bool,
    /// The daemon's own store rebuild asked for it: the crawl state was
    /// cleared, so the crawl that follows replays every row whatever its
    /// flags, and a spawn that is not a `--full` is no reason to drop the
    /// reset (it is the rebuild's own crawl).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    store_rebuild: bool,
}

/// One partially malformed batch as the durable record keeps it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct SkippedBatch {
    /// Batch file BASENAME only: enough to tie a skip back to the stderr
    /// note that named the same file, and nothing about the mail itself.
    file: String,
    /// The first `SKIPPED_LINES_SHOWN` line numbers, ascending.
    lines: Vec<usize>,
    /// How many lines the batch lost in total (`lines` may be cut short).
    count: usize,
    /// Epoch ms of the ingest that skipped them.
    at_ms: u64,
}

const SKIP_RECORD_VERSION: u32 = 1;
const SKIP_RECORD_FILE: &str = "ingest-stats.json";
const SKIP_RECORD_RECENT_MAX: usize = 20;
const SKIPPED_LINES_SHOWN: usize = 8;

/// Serializes this process's read-modify-write of the record — the fold, the
/// rebuild's mark, the settle's save-back and the wipe's delete all take it.
/// Across processes the record's own file lock (`lock_record_file_for`) does
/// that, taken second and released first: the store's writer lock covers the
/// ingest folds only, and the mark and the save-back run in whichever
/// process spawns a crawl.
static SKIP_RECORD_LOCK: Mutex<()> = Mutex::new(());

/// Set when a skipping pass could not be written down (the record was
/// refused, or the write failed): the next successful write then carries
/// `skipped_malformed_total_incomplete`. Process-local like the note it
/// stands in for, so a process that dies before its next write takes the
/// news with it — the total is best-effort across such a failure.
static SKIP_WRITE_LOST: AtomicBool = AtomicBool::new(false);

impl SkipRecord {
    fn empty() -> Self {
        Self {
            version: SKIP_RECORD_VERSION,
            skipped_malformed_total: 0,
            skipping_ingests: 0,
            last_skip_ms: 0,
            recent: Vec::new(),
            skipped_malformed_total_incomplete: false,
            pending_reset: None,
        }
    }

    /// A global full rebuild is starting at `since_ms`: everything held now
    /// is what a FINISHED rebuild replaces, and stays until then.
    fn mark_reset_pending(&mut self, since_ms: u64, store_rebuild: bool) {
        self.pending_reset = Some(PendingReset {
            since_ms,
            carried_total: self.skipped_malformed_total,
            carried_ingests: self.skipping_ingests,
            lost_since: false,
            store_rebuild,
        });
    }

    /// The total is a lower bound from here on.
    fn mark_total_incomplete(&mut self) {
        self.skipped_malformed_total_incomplete = true;
        if let Some(pending) = self.pending_reset.as_mut() {
            pending.lost_since = true;
        }
    }

    /// Apply the pending reset when `crawl_state` shows the rebuild that
    /// asked for it has finished: the carried totals and the entries older
    /// than the mark go, the rebuild's own skips stay. Anything short of that
    /// leaves the record as it is. Pure.
    fn settled(mut self, crawl_state: Option<&Value>, excluded: &[String]) -> Self {
        let Some(pending) = self.pending_reset.clone() else {
            return self;
        };
        if !skip_reset_finished(&pending, crawl_state, excluded) {
            return self;
        }
        self.skipped_malformed_total = self
            .skipped_malformed_total
            .saturating_sub(pending.carried_total);
        self.skipping_ingests = self
            .skipping_ingests
            .saturating_sub(pending.carried_ingests);
        self.recent.retain(|batch| batch.at_ms >= pending.since_ms);
        self.last_skip_ms = self.recent.last().map_or(0, |batch| batch.at_ms);
        self.skipped_malformed_total_incomplete = pending.lost_since;
        self.pending_reset = None;
        self
    }
}

/// Has the rebuild behind `pending` finished? The crawl state must say a
/// crawl (never a bulk job) is `done`, its Mail watermark stamped at or
/// after the mark — a crawl that began after the rebuild was spawned — and
/// its backfill complete: every window back to the horizon has been walked
/// again, and every mirror the config leaves in must have synced in a pass
/// that began after the mark. A cancelled, failed or running crawl, a
/// watermark from before the mark, a backfill still pending and a mirror
/// that did not sync all leave the record alone. Pure.
fn skip_reset_finished(
    pending: &PendingReset,
    crawl_state: Option<&Value>,
    excluded: &[String],
) -> bool {
    let seen = crate::daemon::seen_from_state(crawl_state);
    seen.state == "done"
        && !seen.bulk
        && seen.backfill_complete
        && seen
            .last_completed_ms
            .is_some_and(|stamped| stamped >= pending.since_ms)
        && mirrors_synced_since(crawl_state, excluded, pending.since_ms)
}

/// Did every mirror the config does not leave out sync in a pass that began
/// at or after `since_ms`? A pass can end `done` with Notes or Messages
/// closed, unpermitted or timed out, and a delta pass reads only items newer
/// than the mirror's `watermark_ms`, which a pass where it did not sync
/// carries unchanged: the old items are never re-read, so dropping the
/// record then would hide a loss that is still there. A mirror with no entry
/// in the state has not synced either. Pure.
fn mirrors_synced_since(crawl_state: Option<&Value>, excluded: &[String], since_ms: u64) -> bool {
    let record = crawl_state
        .and_then(|state| state.get("mirrors"))
        .and_then(Value::as_object);
    SOURCES[1..].iter().all(|source| {
        excluded.iter().any(|name| name.as_str() == *source)
            || record
                .and_then(|record| record.get(*source))
                .is_some_and(|entry| {
                    entry.get("synced").and_then(Value::as_bool) == Some(true)
                        && entry
                            .get("watermark_ms")
                            .and_then(Value::as_u64)
                            .is_some_and(|watermark| watermark >= since_ms)
                })
    })
}

fn skip_record_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join(SKIP_RECORD_FILE)
}

/// Pure fold of one ingest pass's skips into the record: the totals, the
/// newest-last `recent` list (capped) and the per-batch line detail (only
/// the first `SKIPPED_LINES_SHOWN` numbers kept, `count` keeps the truth).
fn record_skipped_lines(record: &mut SkipRecord, skipped: &[bite_index::SkippedLines], at_ms: u64) {
    let mut any = false;
    for batch in skipped {
        if batch.lines.is_empty() {
            continue;
        }
        any = true;
        record.skipped_malformed_total += batch.lines.len();
        record.recent.push(SkippedBatch {
            file: batch
                .file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned(),
            lines: batch
                .lines
                .iter()
                .copied()
                .take(SKIPPED_LINES_SHOWN)
                .collect(),
            count: batch.lines.len(),
            at_ms,
        });
    }
    if any {
        record.skipping_ingests += 1;
        record.last_skip_ms = at_ms;
    }
    let overflow = record.recent.len().saturating_sub(SKIP_RECORD_RECENT_MAX);
    if overflow > 0 {
        record.recent.drain(0..overflow);
    }
}

/// What reading the durable record found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SkipRead {
    /// The record, or an empty one when the file is absent (nothing skipped
    /// since the last reset) or holds bytes that are no record at all (the
    /// history is gone either way: the empty one then says the total is a
    /// lower bound).
    Ready(SkipRecord),
    /// The file is there and was not read as a record: an I/O error
    /// (EACCES, EIO, a directory in its place) or a format version this
    /// build does not know. It is never overwritten, and the status says so.
    Refused(String),
}

/// Read the durable record. Only `NotFound` means absent: any other read
/// error, and a newer format, refuse instead of reading as empty, so the
/// next skipping ingest cannot replace history it never saw.
fn read_skip_record(path: &std::path::Path) -> SkipRead {
    // Through the state-file guard like every other state read: a FIFO, a
    // link to a device or a file someone filled is refused unread, so a
    // status cannot block (holding the record lock) or spend the memory.
    let bytes = match crate::daemon::read_state_file(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return SkipRead::Ready(SkipRecord::empty())
        }
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return SkipRead::Refused("is not a plain state file of a sane size".to_string())
        }
        Err(e) => return SkipRead::Refused(format!("cannot be read: {e}")),
    };
    let corrupt = || {
        eprintln!("bite: {SKIP_RECORD_FILE} holds no record — starting a new one, its total is a lower bound");
        let mut record = SkipRecord::empty();
        record.skipped_malformed_total_incomplete = true;
        SkipRead::Ready(record)
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return corrupt();
    };
    match value.get("version").and_then(Value::as_u64) {
        Some(v) if v == u64::from(SKIP_RECORD_VERSION) => serde_json::from_value(value)
            .map(SkipRead::Ready)
            .unwrap_or_else(|_| corrupt()),
        Some(v) => SkipRead::Refused(format!(
            "is a version {v} record; this build reads version {SKIP_RECORD_VERSION}"
        )),
        None => corrupt(),
    }
}

fn write_skip_record(path: &std::path::Path, record: &SkipRecord) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bite_core::fsops::write_private(path, &bytes)
}

/// Attach the durable skip record to the `index_status` output. Present
/// only when lines were skipped since the last reset — healthy output
/// stays key-stable. `skipped_malformed_total` outlives the server
/// process, unlike the `last_errors` note's process-local running total;
/// `skipped_malformed_total_incomplete` (only ever `true`) says the total
/// is a lower bound, and `skipped_malformed_unreadable` that the record
/// could not be read at all.
fn add_durable_skips(out: &mut Value, read: &SkipRead) {
    let record = match read {
        SkipRead::Ready(record) => record,
        SkipRead::Refused(why) => {
            out["skipped_malformed_unreadable"] = json!(format!("{SKIP_RECORD_FILE} {why}"));
            return;
        }
    };
    if record.skipped_malformed_total == 0 && !record.skipped_malformed_total_incomplete {
        return;
    }
    out["skipped_malformed_total"] = json!(record.skipped_malformed_total);
    if record.skipped_malformed_total_incomplete {
        out["skipped_malformed_total_incomplete"] = json!(true);
    }
    out["skipped_malformed_recent"] = json!(record
        .recent
        .iter()
        .map(|b| json!({
            "file": b.file,
            "lines": b.lines,
            "count": b.count,
            "at_ms": b.at_ms,
        }))
        .collect::<Vec<_>>());
}

/// The record as `index_status` reports it: a finished full rebuild's reset
/// applied to what is on disk, and saved the first time it is seen (the
/// `done` state it rests on is gone once the next crawl writes `running`).
fn current_skip_record() -> SkipRead {
    let _serial = SKIP_RECORD_LOCK.lock().unwrap();
    current_skip_record_at(
        &skip_record_path(),
        crawl_state_file().as_ref(),
        &bite_core::config::excluded_sources().sources,
        SKIP_LOCK_WAIT,
    )
}

/// No record file: nothing to settle or to abandon, and a read that finds
/// none creates no lock file either. Any other error (a directory, no
/// permission) is not "absent": the read refuses it by name.
fn record_absent(path: &std::path::Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}

/// `current_skip_record` at `path`, the caller holding `SKIP_RECORD_LOCK`.
fn current_skip_record_at(
    path: &std::path::Path,
    crawl_state: Option<&Value>,
    excluded: &[String],
    wait: std::time::Duration,
) -> SkipRead {
    if record_absent(path) {
        return SkipRead::Ready(SkipRecord::empty());
    }
    let file_lock = lock_record_file_for(path, wait);
    match read_skip_record(path) {
        SkipRead::Ready(record) => {
            let settled = record.clone().settled(crawl_state, excluded);
            // Read-only when the cross-process lock is not ours.
            if settled != record && file_lock.is_ok() {
                save_skip_record(path, &settled);
            }
            SkipRead::Ready(settled)
        }
        refused => refused,
    }
}

/// Write the record; a write that fails is said and leaves the file as it
/// was (the reset it carried is applied again by the next read).
fn save_skip_record(path: &std::path::Path, record: &SkipRecord) {
    if let Err(e) = write_skip_record(path, record) {
        eprintln!("bite: could not persist {SKIP_RECORD_FILE}: {e}");
        record_index_error("ingest-stats", &e.to_string());
    }
}

/// How long a read-modify-write of the record waits for another process's:
/// theirs is a few milliseconds of file I/O.
const SKIP_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The cross-process lock of the record: an exclusive flock on
/// `ingest-stats.lock` beside it, released when the guard drops. The store's
/// writer lock covers the ingest folds only; the rebuild's mark and the
/// settle's save-back run in whichever process spawns a crawl (the daemon, a
/// server, the CLI), so every read-modify-write takes this one too. Taken
/// with the process lock (`SKIP_RECORD_LOCK`) already held, never the other
/// way round. A lock that stays busy past `wait` is an error, not a hang.
fn lock_record_file_for(
    record: &std::path::Path,
    wait: std::time::Duration,
) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;

    let path = record.with_extension("lock");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("cannot open the record lock {}: {e}", path.display()))?;
    let give_up = std::time::Instant::now() + wait;
    loop {
        match fs2::FileExt::try_lock_exclusive(&lock) {
            Ok(()) => return Ok(lock),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < give_up =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(format!(
                    "the record lock {} is busy, another process is writing the record",
                    path.display()
                ))
            }
            Err(e) => return Err(format!("cannot lock {}: {e}", path.display())),
        }
    }
}

fn lock_record_file(record: &std::path::Path) -> Result<std::fs::File, String> {
    lock_record_file_for(record, SKIP_LOCK_WAIT)
}

/// One skipping pass's read-modify-write of the record at `path`: a finished
/// rebuild's reset applied first, the pass folded in, and the sticky
/// incomplete flag set when an earlier pass was lost (`lost_before`). Err =
/// this pass could not be recorded, the file left as it was. The caller
/// holds `SKIP_RECORD_LOCK`; the cross-process lock is taken here.
fn persist_skips(
    path: &std::path::Path,
    crawl_state: Option<&Value>,
    excluded: &[String],
    skipped: &[bite_index::SkippedLines],
    at_ms: u64,
    lost_before: bool,
) -> Result<(), String> {
    let _file_lock = lock_record_file(path)?;
    let record = match read_skip_record(path) {
        SkipRead::Ready(record) => record,
        SkipRead::Refused(why) => return Err(format!("{SKIP_RECORD_FILE} {why}; left as it is")),
    };
    let mut record = record.settled(crawl_state, excluded);
    record_skipped_lines(&mut record, skipped, at_ms);
    if lost_before {
        record.mark_total_incomplete();
    }
    write_skip_record(path, &record)
        .map_err(|e| format!("could not persist {SKIP_RECORD_FILE}: {e}"))
}

/// One ingest pass skipped malformed lines: persist the durable record,
/// then refresh the process-local note. Nothing to do when nothing was
/// skipped — a healthy ingest never touches the record file. A record that
/// cannot be read or written is said on stderr and in `last_errors`, and
/// the next successful write carries `skipped_malformed_total_incomplete`.
fn record_skipped_malformed(report: &bite_index::IngestReport) {
    if report.skipped_malformed == 0 {
        return;
    }
    {
        let _serial = SKIP_RECORD_LOCK.lock().unwrap();
        let persisted = persist_skips(
            &skip_record_path(),
            crawl_state_file().as_ref(),
            &bite_core::config::excluded_sources().sources,
            &report.skipped,
            now_ms(),
            SKIP_WRITE_LOST.load(Ordering::SeqCst),
        );
        match persisted {
            Ok(()) => SKIP_WRITE_LOST.store(false, Ordering::SeqCst),
            Err(why) => {
                eprintln!("bite: {why}");
                record_index_error("ingest-stats", &why);
                SKIP_WRITE_LOST.store(true, Ordering::SeqCst);
            }
        }
    }
    note_skipped_malformed(report.skipped_malformed);
}

/// A global full rebuild is about to spawn its crawler (`since_ms` taken
/// before the spawn): mark the record instead of deleting it, so the
/// entries stay until `SkipRecord::settled` sees that rebuild finish.
fn mark_skip_reset_pending(since_ms: u64, store_rebuild: bool) {
    let _serial = SKIP_RECORD_LOCK.lock().unwrap();
    let lost_before = SKIP_WRITE_LOST.load(Ordering::SeqCst);
    let mark = ResetMark {
        since_ms,
        store_rebuild,
        lost_before,
    };
    // a record that cannot be locked or written: no mark is the conservative
    // outcome (the entries stay, the rebuild resets nothing)
    match mark_reset_pending_at(
        &skip_record_path(),
        mark,
        crawl_state_file().as_ref(),
        &bite_core::config::excluded_sources().sources,
        SKIP_LOCK_WAIT,
    ) {
        // a lost pass is in the record now, so the note that stood for it goes
        Ok(()) if lost_before => SKIP_WRITE_LOST.store(false, Ordering::SeqCst),
        Ok(()) => {}
        Err(why) => {
            eprintln!("bite: {why}; the rebuild's reset is not recorded");
            record_index_error("ingest-stats", &why);
        }
    }
}

/// What a rebuild's mark says about itself.
#[derive(Clone, Copy)]
struct ResetMark {
    /// The clock taken before the crawler could exist.
    since_ms: u64,
    /// The daemon's own store rebuild, not a `--full` someone asked for.
    store_rebuild: bool,
    /// A pass was lost before the mark (`SKIP_WRITE_LOST`).
    lost_before: bool,
}

/// The mark of `mark_skip_reset_pending` at `path`, under the cross-process
/// lock (waiting at most `wait` for it). A record that holds nothing and is
/// no lower bound has nothing to reset and is not marked. A pass lost before
/// the mark is folded into the record first, so that only a pass lost AFTER
/// the mark keeps the total a lower bound once the rebuild has finished.
fn mark_reset_pending_at(
    path: &std::path::Path,
    mark: ResetMark,
    crawl_state: Option<&Value>,
    excluded: &[String],
    wait: std::time::Duration,
) -> Result<(), String> {
    // A healthy install (no record, no lost pass) gets no lock file.
    if record_absent(path) && !mark.lost_before {
        return Ok(());
    }
    let _file_lock = lock_record_file_for(path, wait)?;
    let record = match read_skip_record(path) {
        SkipRead::Ready(record) => record,
        SkipRead::Refused(why) => return Err(format!("{SKIP_RECORD_FILE} {why}")),
    };
    // an earlier rebuild that already finished is applied before the new
    // mark replaces its pending reset
    let mut record = record.settled(crawl_state, excluded);
    if mark.lost_before {
        record.skipped_malformed_total_incomplete = true;
    }
    if record.skipped_malformed_total == 0
        && !record.skipped_malformed_total_incomplete
        && record.pending_reset.is_none()
    {
        return Ok(());
    }
    record.mark_reset_pending(mark.since_ms, mark.store_rebuild);
    write_skip_record(path, &record)
        .map_err(|e| format!("could not persist {SKIP_RECORD_FILE}: {e}"))
}

/// Before a crawl is spawned (under the spawn lock, no crawler alive, the
/// crawl state still holding the last crawl's word): save the reset a
/// finished rebuild earned, since the new worker is about to overwrite the
/// `done` it rests on; and, for a spawn that is not itself a global full
/// rebuild (`abandon_unsettled`), end a reset that is STILL pending — the
/// crawl state does not say whether a crawl was `--full`, so a delta crawl
/// that ends `done` later would reset a record whose lines were never
/// re-read. The entries stay; a person runs `bite index rebuild --full`
/// again.
fn settle_skip_record_for_spawn(abandon_unsettled: bool) {
    let _serial = SKIP_RECORD_LOCK.lock().unwrap();
    let path = skip_record_path();
    let state = crawl_state_file();
    let excluded = bite_core::config::excluded_sources().sources;
    if let Err(why) = settle_skip_record_at(
        &path,
        state.as_ref(),
        &excluded,
        abandon_unsettled,
        SKIP_LOCK_WAIT,
    ) {
        eprintln!("bite: {why}");
        record_index_error("ingest-stats", &why);
    }
}

fn settle_skip_record_at(
    path: &std::path::Path,
    crawl_state: Option<&Value>,
    excluded: &[String],
    abandon_unsettled: bool,
    wait: std::time::Duration,
) -> Result<(), String> {
    if record_absent(path) {
        return Ok(());
    }
    let _file_lock = lock_record_file_for(path, wait)?;
    let SkipRead::Ready(record) = read_skip_record(path) else {
        return Ok(()); // refused: left as it is, and said by the status
    };
    let mut settled = record.clone().settled(crawl_state, excluded);
    let abandon = abandon_unsettled
        && settled
            .pending_reset
            .as_ref()
            .is_some_and(|pending| !pending.store_rebuild);
    if abandon {
        settled.pending_reset = None;
        eprintln!(
            "bite: a crawl starts before the full rebuild's reset settled; the record of \
             skipped lines stays (run `bite index rebuild --full` again to reset it)"
        );
    }
    if settled != record {
        write_skip_record(path, &settled)
            .map_err(|e| format!("could not persist {SKIP_RECORD_FILE}: {e}"))?;
    }
    Ok(())
}

/// `index_wipe`: the record goes under both locks a writer takes — this
/// process's `SKIP_RECORD_LOCK` and the record's file lock — so that neither
/// a fold nor an `index_status` in another process (which reads the record,
/// then saves the settled one back) can write the old totals over the wiped
/// index. A lock that stays busy does not stop the wipe: the record goes
/// anyway and the wipe says so, on stderr and in `last_errors`. Every batch
/// is re-crawled into the fresh index, so nothing it counted is still
/// missing and a lost pass no longer matters.
fn clear_skip_record() {
    let _serial = SKIP_RECORD_LOCK.lock().unwrap();
    if let Err(why) = clear_skip_record_at(&skip_record_path(), SKIP_LOCK_WAIT) {
        eprintln!("bite: {why}");
        record_index_error("ingest-stats", &why);
    }
    SKIP_WRITE_LOST.store(false, Ordering::SeqCst);
}

/// The delete of `clear_skip_record` at `path`, the caller holding
/// `SKIP_RECORD_LOCK`: wait at most `wait` for the cross-process lock, then
/// delete the record whether or not the lock came. Err only says that it
/// went without the lock, so a write in flight can bring the old totals
/// back. The lock file stays: unlinking one another process holds would let
/// a third take a fresh lock on the same name, and the two would not
/// exclude each other.
fn clear_skip_record_at(path: &std::path::Path, wait: std::time::Duration) -> Result<(), String> {
    // No record: nothing to delete, and no lock file made for it.
    if record_absent(path) {
        return Ok(());
    }
    let held = lock_record_file_for(path, wait);
    let _ = std::fs::remove_file(path);
    match held {
        // the lock is released here, after the delete
        Ok(_lock) => Ok(()),
        Err(why) => Err(format!(
            "{why}; the record was deleted anyway, so a write in flight can bring the old totals back"
        )),
    }
}

/// RAII guard for `IN_INGEST_PENDING`: set on acquire, cleared on drop —
/// panic-safe, so a panicking ingest can never wedge this process's
/// opportunistic ingest path permanently.
struct IngestPendingGuard;

impl IngestPendingGuard {
    fn acquire() -> Self {
        IN_INGEST_PENDING.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for IngestPendingGuard {
    fn drop(&mut self) {
        IN_INGEST_PENDING.store(false, Ordering::SeqCst);
    }
}

fn dir() -> std::path::PathBuf {
    bite_core::config::data_dir().join("index.lance")
}

fn staging() -> std::path::PathBuf {
    bite_core::config::data_dir().join("batches")
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Gate for the opportunistic auto-ingest: staged batches exist AND enough
/// time has passed since this process's last attempt (hot tool loops must
/// not dir-scan constantly).
fn auto_ingest_due(last_attempt_ms: u64, now_ms: u64, staged: usize, min_interval_ms: u64) -> bool {
    staged > 0 && now_ms.saturating_sub(last_attempt_ms) >= min_interval_ms
}

/// Top-level `*.jsonl` batch FILES in `dir` (quarantine/ is a subdir and
/// never matches; directories with jsonl-ish names don't count).
pub(crate) fn staged_batch_count_in(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_type().map(|t| t.is_file()).unwrap_or(false)
                        && e.path().extension().map(|x| x == "jsonl").unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

/// Open-once cell for the process-wide index handle. The mutex guards ONLY
/// lazy initialization — one thread opens the store, everyone else clones
/// the `Arc`. It is deliberately never held across queries or maintenance.
fn shared_index() -> Result<Arc<bite_index::EntityIndex>, BiteError> {
    shared_index_raw().map_err(|e| {
        BiteError::from(BridgeError::new(
            "index_unavailable",
            format!("cannot open entity index: {e}"),
        ))
    })
}

/// `shared_index` with the store's own error, which the daemon classifies
/// (see `daemon_store_check`).
fn shared_index_raw() -> Result<Arc<bite_index::EntityIndex>, bite_index::IndexError> {
    let mut guard = INDEX.lock().unwrap();
    if guard.is_none() {
        *guard = Some(Arc::new(bite_index::EntityIndex::open(&dir())?));
    }
    Ok(Arc::clone(guard.as_ref().unwrap()))
}

// ── a store that cannot be opened (dec-sp347e, int-gmrvvh#ac4) ──

/// What a store moved aside is renamed to, in the same folder, followed by
/// the epoch ms of the move.
pub(crate) const CORRUPT_STORE_PREFIX: &str = "index.lance.corrupt-";

/// The record of the last rebuild, in the data dir: `{"at_ms": N,
/// "kept_as": "index.lance.corrupt-N", "crawl_state_cleared": bool}`, a
/// file name and never a path.
const REBUILT_FILE: &str = "index-rebuilt.json";

/// How long `bite index status` shows `rebuilt` after a rebuild.
pub(crate) const REBUILT_SHOWN_MS: u64 = 30 * 86_400_000;

/// The crawl state's keys a rebuild clears, so the next crawl is a full
/// one: Mail's watermark, its backfill cursor and verdict, and the mirrors
/// record. Every other key (the failures, the job, the state) is kept, and
/// so are `mail_source` and `mail_source_reason`: they say how the last
/// pass read Mail, not what the store holds, and with no watermark the
/// worker's disk pass starts over from no snapshot anyway (dec-nnrtcj).
const CLEARED_BY_REBUILD: [&str; 4] = [
    "mail_completed_at",
    "backfill_edge_ms",
    "backfill_complete",
    "mirrors",
];

/// Is `name` a store moved aside: the prefix and the digits of its ms?
pub(crate) fn is_corrupt_store_name(name: &str) -> bool {
    name.strip_prefix(CORRUPT_STORE_PREFIX)
        .is_some_and(|ms| (1..=20).contains(&ms.len()) && ms.bytes().all(|b| b.is_ascii_digit()))
}

/// The stores moved aside in `data`, newest first, as file names.
fn corrupt_stores_in(data: &std::path::Path) -> Vec<String> {
    let mut kept: Vec<(u64, String)> = std::fs::read_dir(data)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| is_corrupt_store_name(name))
                .filter_map(|name| {
                    let ms = name[CORRUPT_STORE_PREFIX.len()..].parse().ok()?;
                    Some((ms, name))
                })
                .collect()
        })
        .unwrap_or_default();
    kept.sort_by(|a, b| b.cmp(a));
    kept.into_iter().map(|(_, name)| name).collect()
}

/// What a daemon tick found when it looked at the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreCheck {
    /// The store is open, or there is none yet to look at.
    Ready,
    /// It could not be opened and its own files were at fault: it was
    /// moved aside under `kept_as` and an empty one opened.
    Rebuilt { kept_as: String },
    /// It could not be opened for a reason around it (a permission, a
    /// lock, a full disk): left as it is, and the steps that need it say
    /// why.
    Unavailable,
    /// Its own files are at fault, and a writer in another process (a
    /// `bite mcp` server, the CLI) holds its writer lock: left for a later
    /// tick, since the lock file moves with the folder and that writer
    /// would go on writing into the store moved aside.
    Busy,
    /// Its own files are at fault, and the last rebuild is less than
    /// `REBUILD_EVERY_MS` old: left as it is, so a store that keeps failing
    /// is not moved aside again on every tick.
    RebuiltRecently,
}

/// At most one rebuild in this long: a store that fails again soon after
/// one is left where it is, and the heartbeat says so.
pub(crate) const REBUILD_EVERY_MS: u64 = 6 * 3_600_000;

/// How long a tick waits before it looks again at a store that read as
/// corrupt, before it acts on that.
const STORE_SECOND_LOOK: std::time::Duration = std::time::Duration::from_secs(1);

/// For the daemon's tick only: open the store the way every index call
/// does, and when that fails because the store's own files cannot be read,
/// move it aside (kept, never deleted) and open an empty one in its place.
/// A `bite mcp` server never does this: it reports `index_unavailable`.
/// An error is a rebuild that could not be finished, reported with nothing
/// left half done.
pub(crate) fn daemon_store_check(now_ms: u64) -> Result<StoreCheck, String> {
    let data = bite_core::config::data_dir();
    let store = dir();
    // A rebuild a killed daemon left half way is finished or undone first.
    settle_pending_rebuild(&data);
    // No store yet: the first index call creates one, and nothing can be
    // wrong with what is not there. One already open is handed back as it
    // is, at no cost.
    if std::fs::symlink_metadata(&store).is_err() {
        return Ok(StoreCheck::Ready);
    }
    let error = match shared_index_raw() {
        Ok(_) => return Ok(StoreCheck::Ready),
        Err(e) => e,
    };
    if bite_index::classify_open_error(&error) != bite_index::StoreOpenFailure::Corrupt {
        return Ok(StoreCheck::Unavailable);
    }
    // A second look a moment later: a store another process is creating
    // right now (its table listed, its first manifest not yet written)
    // reads as a table with no versions, and is whole by then.
    std::thread::sleep(STORE_SECOND_LOOK);
    let error = match shared_index_raw() {
        Ok(_) => return Ok(StoreCheck::Ready),
        Err(e) if bite_index::classify_open_error(&e) == bite_index::StoreOpenFailure::Corrupt => e,
        Err(_) => return Ok(StoreCheck::Unavailable),
    };
    if rebuilt_recently(read_rebuilt(&data).as_ref(), now_ms) {
        eprintln!(
            "bite daemon: the index store cannot be opened ({error}); it was rebuilt less than \
             {} hours ago, so it is left as it is",
            REBUILD_EVERY_MS / 3_600_000
        );
        return Ok(StoreCheck::RebuiltRecently);
    }
    eprintln!("bite daemon: the index store cannot be opened ({error}); moving it aside");
    rebuild_store(
        &data,
        &store,
        now_ms,
        |from, to| std::fs::rename(from, to),
        || shared_index_raw().map(|_| ()).map_err(|e| e.to_string()),
    )
}

/// Was the store rebuilt less than `REBUILD_EVERY_MS` ago, by `record`? A
/// stamp ahead of the clock counts as now: a wrong clock must not let the
/// store be moved aside on every tick. Pure.
pub(crate) fn rebuilt_recently(record: Option<&Value>, now_ms: u64) -> bool {
    record
        .and_then(|record| record["at_ms"].as_u64())
        .is_some_and(|at_ms| now_ms.saturating_sub(at_ms.min(now_ms)) < REBUILD_EVERY_MS)
}

/// Move the store at `store` aside as `index.lance.corrupt-<ms>` in `data`,
/// open an empty store in its place (`open`) and record the rebuild in
/// `index-rebuilt.json`, in an order that never leaves half of it done:
///
/// 1. the store's writer lock is taken, without waiting; a writer that
///    holds it is `Busy`, and nothing is touched;
/// 2. the record is written, marked `pending`, with the name the store
///    will be kept as and the record it replaces (`previous`);
/// 3. the store is renamed (`rename`), still under its lock; when that
///    fails the record is put back as it was;
/// 4. the empty store is opened; when that fails the store is renamed back
///    and the record put back, or, when an empty folder is already in the
///    way, the rebuild stands as done and the error says so;
/// 5. the record loses its `pending` mark.
///
/// A daemon killed between two steps leaves a `pending` record, which the
/// next tick finishes or undoes by whether the kept name is on disk
/// (`settle_pending_rebuild`). The crawl state is cleared by
/// `clear_crawl_state_after_rebuild`, once no crawl is alive to write back
/// what it read before. `purge-scopes.json` is not touched: it lives
/// beside the store, so the scopes keep their rows out of the new one.
fn rebuild_store(
    data: &std::path::Path,
    store: &std::path::Path,
    now_ms: u64,
    rename: impl Fn(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
    open: impl FnOnce() -> Result<(), String>,
) -> Result<StoreCheck, String> {
    let mut at_ms = now_ms;
    let kept_as = loop {
        let name = format!("{CORRUPT_STORE_PREFIX}{at_ms}");
        if std::fs::symlink_metadata(data.join(&name)).is_err() {
            break name;
        }
        at_ms += 1;
    };
    let kept = data.join(&kept_as);
    let lock = match bite_index::lock_store_writer(store) {
        Ok(lock) => lock,
        Err(bite_index::LockError::Busy) => return Ok(StoreCheck::Busy),
        Err(bite_index::LockError::Io(e)) => {
            return Err(format!(
                "cannot lock the index store to move it aside, so it is left where it is: {e}"
            ))
        }
    };
    let record_path = data.join(REBUILT_FILE);
    let previous = read_rebuilt(data);
    let done = json!({ "at_ms": now_ms, "kept_as": kept_as, "crawl_state_cleared": false });
    let mut pending = done.clone();
    pending["pending"] = json!(true);
    pending["previous"] = previous.clone().unwrap_or(Value::Null);
    bite_core::fsops::write_private(
        &record_path,
        &serde_json::to_vec(&pending).unwrap_or_default(),
    )
    .map_err(|e| {
        format!("cannot record the rebuild of the index store, so it is left where it is: {e}")
    })?;
    if let Err(e) = rename(store, &kept) {
        put_back_record(&record_path, previous.as_ref());
        return Err(format!(
            "cannot move the index store aside, so it is left where it is: {e}"
        ));
    }
    drop(lock);
    if let Err(e) = open() {
        // Only an empty folder the open made goes; anything in it stays.
        let _ = std::fs::remove_dir(store);
        if rename(&kept, store).is_ok() {
            put_back_record(&record_path, previous.as_ref());
            return Err(format!(
                "cannot open an empty index store, so the old one was put back: {e}"
            ));
        }
        write_rebuilt(&record_path, &done);
        return Err(format!(
            "cannot open an empty index store; the old one is kept as `{kept_as}`: {e}"
        ));
    }
    write_rebuilt(&record_path, &done);
    Ok(StoreCheck::Rebuilt { kept_as })
}

/// Write the rebuild record, best effort: a record still marked `pending`
/// is finished by the next tick (`settle_pending_rebuild`).
fn write_rebuilt(path: &std::path::Path, record: &Value) {
    if let Err(e) =
        bite_core::fsops::write_private(path, &serde_json::to_vec(record).unwrap_or_default())
    {
        eprintln!("bite daemon: cannot record the rebuild of the index store: {e}");
    }
}

/// Put the rebuild record back as it was before a rebuild that did not
/// happen: the record it replaced, or none.
fn put_back_record(path: &std::path::Path, previous: Option<&Value>) {
    let undone = match previous {
        Some(previous) => {
            bite_core::fsops::write_private(path, &serde_json::to_vec(previous).unwrap_or_default())
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    if let Err(e) = undone {
        eprintln!("bite daemon: cannot undo the record of a rebuild that did not happen: {e}");
    }
}

/// A rebuild record still marked `pending` was left by a daemon killed in
/// the middle of `rebuild_store`: when the store was moved (its kept name
/// is on disk) the rebuild stands and the mark goes; when it was not, the
/// record goes back to the one it replaced.
fn settle_pending_rebuild(data: &std::path::Path) {
    let Some(mut record) = read_rebuilt(data) else {
        return;
    };
    if record.get("pending").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let path = data.join(REBUILT_FILE);
    let moved = record["kept_as"]
        .as_str()
        .filter(|name| is_corrupt_store_name(name))
        .is_some_and(|name| std::fs::symlink_metadata(data.join(name)).is_ok());
    if moved {
        if let Some(fields) = record.as_object_mut() {
            fields.remove("pending");
            fields.remove("previous");
        }
        write_rebuilt(&path, &record);
    } else {
        let previous = record
            .get("previous")
            .filter(|previous| previous.is_object())
            .cloned();
        put_back_record(&path, previous.as_ref());
    }
}

/// The rebuild record in `data`, read as a plain file of a sane size.
fn read_rebuilt(data: &std::path::Path) -> Option<Value> {
    serde_json::from_slice(&crate::daemon::read_state_file(&data.join(REBUILT_FILE)).ok()?).ok()
}

/// The rebuild record in `data` when it is one that happened: not one a
/// rebuild under way (or killed half way) marked `pending`.
fn read_rebuilt_done(data: &std::path::Path) -> Option<Value> {
    read_rebuilt(data).filter(|record| record.get("pending").and_then(Value::as_bool) != Some(true))
}

/// After a rebuild, clear the crawl state's watermark, backfill cursor and
/// mirrors record, so the next crawl is a full one into the empty store.
/// Waits for a tick with no crawl alive: a live worker writes back what it
/// read when it started. Under the spawn lock, so no crawl starts between
/// the look and the write; a lock another spawner holds is the next tick's
/// turn. Every other key is kept, and the file is replaced atomically. A
/// crawl state that cannot be read is left: it is moved aside on its own,
/// and then the next crawl is a full one anyway. True when it cleared
/// something this tick.
pub(crate) fn clear_crawl_state_after_rebuild() -> Result<bool, String> {
    let data = bite_core::config::data_dir();
    let Some(mut record) = read_rebuilt_done(&data) else {
        return Ok(false);
    };
    if record["crawl_state_cleared"].as_bool() != Some(false) {
        return Ok(false);
    }
    let Some(_spawn_lock) = take_spawn_lock().map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    if crawl_running() {
        return Ok(false);
    }
    let path = data.join("crawl-state.json");
    let mut cleared = false;
    if let Ok(text) = crate::daemon::read_state_file(&path) {
        if let Ok(Value::Object(mut state)) = serde_json::from_slice::<Value>(&text) {
            for key in CLEARED_BY_REBUILD {
                cleared |= state.remove(key).is_some();
            }
            if cleared {
                bite_core::fsops::write_private(
                    &path,
                    &serde_json::to_vec(&state).unwrap_or_default(),
                )
                .map_err(|e| format!("cannot clear the crawl state after a rebuild: {e}"))?;
            }
        }
    }
    // The next crawl re-stages every live row into the empty store, as a
    // global `--full` does: the lines the skip record names are read again
    // (and skipped again if still malformed), so it is marked for the same
    // reset. Under the spawn lock held above, before any crawl can start.
    mark_skip_reset_pending(now_ms(), true);
    record["crawl_state_cleared"] = json!(true);
    bite_core::fsops::write_private(
        &data.join(REBUILT_FILE),
        &serde_json::to_vec(&record).unwrap_or_default(),
    )
    .map_err(|e| format!("cannot record the rebuild of the index store: {e}"))?;
    Ok(cleared)
}

/// The last rebuild, as `bite index status` reads it: when, the name the
/// store was kept as, and every store moved aside in the data dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rebuilt {
    pub(crate) at_ms: u64,
    /// The name the last rebuild moved the store to, when it is one.
    pub(crate) kept_as: Option<String>,
    /// Every store moved aside that is still in the data dir, newest
    /// first: none is ever deleted, so a person removes them.
    pub(crate) kept: Vec<String>,
}

/// The last rebuild in the data dir, when there was one.
fn rebuilt_now() -> Option<Rebuilt> {
    let data = bite_core::config::data_dir();
    let record = read_rebuilt_done(&data)?;
    Some(Rebuilt {
        at_ms: record["at_ms"].as_u64()?,
        kept_as: record["kept_as"]
            .as_str()
            .filter(|name| is_corrupt_store_name(name))
            .map(str::to_string),
        kept: corrupt_stores_in(&data),
    })
}

/// `rebuilt` in `bite index status`: shown for 30 days after a rebuild. A
/// stamp more than one crawl interval ahead of the clock was written by a
/// wrong clock and is not shown. Pure.
fn rebuilt_json(rebuilt: Option<&Rebuilt>, now_ms: u64) -> Option<Value> {
    let rebuilt = rebuilt?;
    if rebuilt.at_ms > now_ms.saturating_add(crate::daemon::CRAWL_DUE_MS) {
        return None;
    }
    let age_ms = now_ms.saturating_sub(rebuilt.at_ms);
    (age_ms <= REBUILT_SHOWN_MS)
        .then(|| json!({ "at_ms": rebuilt.at_ms, "age_ms": age_ms, "kept": rebuilt.kept }))
}

/// Open (or reuse) the entity index and run `f`. Opportunistically ingests
/// staged batches first (throttled + cross-process locked — see
/// `ingest_pending_if_due`), so queries and status see fresh data.
///
/// The global `INDEX` mutex is released BEFORE ingest/query/FTS-refresh run:
/// maintenance here can take seconds (a merge-insert plus `optimize`), and
/// holding the process-wide lock across it made EVERY other index tool call
/// queue behind one caller's maintenance. Correctness without the big lock:
/// writes serialize on the store's cross-process `.writer.lock` (see
/// `ingest_pending_if_due` and `EntityIndex::lock_writer`), opportunistic
/// ingest deduplicates itself on the `.ingest.lock` file lock, and `f` only
/// ever reads — reads open the current dataset version, and an
/// `index_forget` in flight (here or in another process) prunes old
/// versions eagerly, so a scan pinned to one can hit a transient
/// not-found; every read path that pins a version (`EntityIndex::search`,
/// `count` and `stats`) covers that window with one retry on a fresh
/// table handle.
pub fn with_index<T>(
    f: impl FnOnce(&bite_index::EntityIndex) -> Result<T, BiteError>,
) -> Result<T, BiteError> {
    let index = shared_index()?;
    // Ordering: ingest BEFORE f, so queries see fresh data. Never fails the
    // outer call. The detached bite-crawl worker stages batches via atomic
    // rename, so this snapshot of the staging dir is always well-formed;
    // batches that appear mid-ingest are picked up on a later call.
    if !IN_INGEST_PENDING.load(Ordering::SeqCst) {
        ingest_pending_if_due(&index);
    }
    let out = f(&index);
    // Post-settle FTS refresh LAST: batches that landed after the final
    // mid-crawl ingest must be folded in only after they were ingested
    // (fold-then-ingest would mark a crawl state whose newest rows stay
    // unindexed until the next crawl). No-op within milliseconds when the
    // marker already matches — unindexed rows stay searchable meanwhile.
    refresh_fts_after_settled_crawl(&index);
    out
}

/// Opportunistic auto-ingest: cheap gate (30 s throttle FIRST — inside the
/// window we don't even dir-scan the staging dir), then a non-blocking
/// cross-process `.ingest.lock`, then the store's writer lock so LanceDB
/// writes serialize against the spawn/rebuild ingest path and `index_wipe`
/// (which hold ONLY the writer lock). If anything at all goes wrong (lock
/// held, Busy writer, ingest error), stand down silently — the next index
/// touch after the throttle catches up, and `ingest_pending`
/// (spawn/rebuild) remains the authoritative path.
fn ingest_pending_if_due(index: &bite_index::EntityIndex) {
    if IN_INGEST_PENDING.load(Ordering::SeqCst) {
        return; // spawn/rebuild path is ingesting and wants its own reporting
    }
    let now = now_ms();
    let last = LAST_AUTO_INGEST_MS.load(Ordering::SeqCst);
    // Throttle BEFORE the scan: the staging-dir scan is exactly what the
    // throttle exists to keep out of hot tool loops, so it only runs once
    // the window has elapsed.
    if now.saturating_sub(last) < AUTO_INGEST_THROTTLE_MS {
        return;
    }
    let staged = staged_batch_count_in(&staging());
    if !auto_ingest_due(last, now, staged, AUTO_INGEST_THROTTLE_MS) {
        return;
    }
    LAST_AUTO_INGEST_MS.store(now, Ordering::SeqCst);

    let lock_path = bite_core::config::data_dir().join(".ingest.lock");
    let Ok(lock) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
    else {
        return; // cannot even open the lock file — stand down
    };
    if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        // Another auto-ingest holds the staging lock — in this server (an
        // overlapping `job_progress` ingest) or another process — and will
        // catch up.
        return;
    }
    // The staging lock only serializes auto-ingests against EACH OTHER.
    // The spawn/rebuild ingest path and `index_wipe` hold only the store's
    // writer lock, so without taking it too, auto-ingest could run
    // concurrent LanceDB merge-inserts against them (spurious
    // index_ingest_failed / wipe failures). Busy → the explicit path owns
    // the table right now; stand down silently and let a later touch retry.
    let Ok(_writer) = index.lock_writer() else {
        return;
    };
    match bite_index::ingest_staged_reported(
        index,
        &staging(),
        &read_purge_scopes(&purge_scopes_path()),
        ingest_options(),
    ) {
        Ok(report) => record_skipped_malformed(&report),
        Err(e) => {
            eprintln!("bite auto-ingest error: {e}");
            record_index_error("auto-ingest", &e.to_string());
        }
    }
    let _ = fs2::FileExt::unlock(&lock);
    // writer lock still held here (guard `_writer` lives to fn end), so the
    // optimize serializes against concurrent ingests
    refresh_fts_if_crawl_settled(index);
    crate::jobs::set_pending_batches(pending_batches());
}

/// How many background index failures are recorded. A caller that runs
/// work which records failures without failing (the FTS fold, the
/// opportunistic ingest) takes this before and reads the rest after.
pub(crate) fn index_error_count() -> usize {
    LAST_INDEX_ERRORS.lock().unwrap().len()
}

/// The background index failures recorded since `since` were counted.
pub(crate) fn index_errors_since(since: usize) -> Vec<String> {
    // One lock, held once: the count is taken under it, since taking it
    // through `index_error_count` would lock the same mutex twice.
    let errors = LAST_INDEX_ERRORS.lock().unwrap();
    errors[since.min(errors.len())..].to_vec()
}

/// Record a background index failure for `index_status`'s `last_errors`.
/// Consecutive identical entries are not stacked (a hot loop would spam the
/// same line) and the list is capped — an agent needs the recent tail, not
/// a full log.
fn record_index_error(source: &str, err: &str) {
    let mut errs = LAST_INDEX_ERRORS.lock().unwrap();
    let entry = format!("{source}: {err}");
    if errs.last().map(|l| l.as_str()) == Some(entry.as_str()) {
        return;
    }
    errs.push(entry);
    let overflow = errs.len().saturating_sub(LAST_ERRORS_MAX);
    if overflow > 0 {
        errs.drain(0..overflow);
    }
}

/// Surface a malformed-line skip where the clients of THIS process look.
/// The batch file is deleted once ingested and the crawl watermark has
/// already moved past it, so the stderr note alone leaves no trace
/// `index_status` can see — records silently missing from the index.
/// The note lasts as long as the process that ran the ingest; the durable
/// count and the per-batch line detail live in `ingest-stats.json`
/// (`record_skipped_malformed`), which `index_status` reports as
/// `skipped_malformed_total` / `skipped_malformed_recent`.
/// ONE entry carrying a RUNNING TOTAL since process start, never one per
/// ingest: `record_index_error` drops an entry identical to the last one,
/// so a streak of same-sized skips (a crawler bug breaking one field in
/// each batch) would collapse into a single line that understates the
/// loss. The refreshed note replaces the previous one at the tail, where
/// the newest event belongs, so it takes one slot and can never evict the
/// real failures from the `LAST_ERRORS_MAX` tail. File names and line
/// numbers stay on stderr and in the durable record (neither carries line
/// content).
fn note_skipped_malformed(skipped_malformed: usize) {
    if skipped_malformed == 0 {
        return;
    }
    // The increment and the entry replacement happen under ONE lock. Two
    // notes can run at once in this process (the helper thread and the
    // crawl start both ingest); incremented first, the lower total could
    // be pushed last and the tail would understate the loss until the
    // next skip.
    let mut errs = LAST_INDEX_ERRORS.lock().unwrap();
    let total =
        SKIPPED_MALFORMED_TOTAL.fetch_add(skipped_malformed, Ordering::Relaxed) + skipped_malformed;
    let entry = format!(
        "{SKIPPED_NOTE_PREFIX}{total} malformed line(s) from staged batches so far in this process; \
         those records are not in the index (files and line numbers are noted on stderr)"
    );
    if let Some(i) = errs.iter().position(|e| e.starts_with(SKIPPED_NOTE_PREFIX)) {
        errs.remove(i);
    }
    errs.push(entry);
    let overflow = errs.len().saturating_sub(LAST_ERRORS_MAX);
    if overflow > 0 {
        errs.drain(0..overflow);
    }
}

/// Raw `crawl-state.json` text — the signature for "which crawl state has
/// been folded into the FTS index". None = no crawl ever recorded state.
fn crawl_state_raw() -> Option<String> {
    std::fs::read_to_string(bite_core::config::data_dir().join("crawl-state.json")).ok()
}

/// Pure gate for the cached crawl-state read: usable only while the TTL
/// has not elapsed. Checked with a GUARDED subtraction (not saturating):
/// a backwards wall-clock step (NTP correction, manual change, a fix-up
/// after sleep) must read as stale — saturating math would clamp elapsed
/// to 0 and keep the entry "fresh" for however long the clock stepped
/// back.
fn crawl_state_cache_usable(cached_at_ms: u64, now_ms: u64, ttl_ms: u64) -> bool {
    now_ms >= cached_at_ms && now_ms - cached_at_ms <= ttl_ms
}

/// Cache a crawl-state read THIS process just made — raw text plus the
/// `state` field parsed from it (once, here) — and return the pair.
/// Production callers: the read-only gate's miss path and the fold, which
/// seeds the cache with the text it just acted on.
fn store_crawl_state(
    cache: &Mutex<Option<CrawlStateHit>>,
    raw: Option<String>,
    now_ms: u64,
) -> Option<(String, String)> {
    let state = raw
        .as_deref()
        .map_or_else(|| "unknown".to_string(), crawl_state_of);
    *cache.lock().unwrap() = Some(CrawlStateHit {
        raw: raw.clone(),
        state: state.clone(),
        at_ms: now_ms,
    });
    raw.map(|raw| (raw, state))
}

/// Injectable core of `crawl_state_raw_cached`: consult `cache` for a read
/// still within `ttl_ms`; on a miss or staleness run `fresh_read` and
/// cache the result — BOTH the hit and the miss (unlike the liveness
/// verdict, a not-found file is as cacheable as a found one: see
/// `CrawlStateHit`). Returns the raw text AND its parsed `state`, so a
/// hit skips the file read and the JSON parse alike.
fn cached_crawl_state_raw(
    cache: &Mutex<Option<CrawlStateHit>>,
    now_ms: u64,
    ttl_ms: u64,
    fresh_read: &mut dyn FnMut() -> Option<String>,
) -> Option<(String, String)> {
    if let Some(hit) = cache.lock().unwrap().as_ref() {
        if crawl_state_cache_usable(hit.at_ms, now_ms, ttl_ms) {
            return hit.raw.clone().map(|raw| (raw, hit.state.clone()));
        }
    }
    let raw = fresh_read();
    store_crawl_state(cache, raw, now_ms)
}

/// TTL-cached `crawl-state.json` read for the READ-ONLY FTS gate only —
/// raw text plus parsed `state`, so a hit touches neither the file nor
/// the JSON parser. The authoritative fold
/// (`refresh_fts_if_crawl_settled`, under the writer lock) keeps the
/// fresh read, so the marker it writes is always the state text it
/// actually optimized for.
fn crawl_state_raw_cached() -> Option<(String, String)> {
    let path = bite_core::config::data_dir().join("crawl-state.json");
    cached_crawl_state_raw(
        &CRAWL_STATE_CACHE,
        now_ms(),
        CRAWL_STATE_READ_TTL_MS,
        &mut || std::fs::read_to_string(&path).ok(),
    )
}

/// Re-seed the gate's TTL cache with a read this process just made on the
/// writer side (the fold) and hand the parsed pair back to the caller.
/// Without this the gate keeps serving the PRE-fold text for up to one
/// TTL after every settle — re-taking the writer lock on each call for a
/// fold that already happened.
fn seed_crawl_state_cache(raw: Option<String>) -> Option<(String, String)> {
    store_crawl_state(&CRAWL_STATE_CACHE, raw, now_ms())
}

/// Parsed `state` field of raw crawl-state text ("unknown" when unparseable).
fn crawl_state_of(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.get("state").and_then(|s| s.as_str()).map(String::from))
        .unwrap_or_else(|| "unknown".to_string())
}

fn fts_refresh_marker_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join("fts-refresh.json")
}

/// Pure gate for the post-settle FTS refresh (see
/// `refresh_fts_if_crawl_settled` for why it must not run mid-crawl).
fn fts_refresh_settled(state: &str, crawler_alive: bool) -> bool {
    if crawler_alive {
        return false;
    }
    // never_run/unknown = no (readable) crawl ever recorded state — there
    // is no crawl whose rows could be sitting unindexed
    !matches!(state, "never_run" | "unknown")
}

/// Is there a settled crawl state whose rows have not been folded into the
/// FTS index yet? Cheap: a marker read plus the TTL-cached crawl-state
/// read, plus a pid check only when the crawl-state text actually differs
/// from the marker. Read-only — rides the TTL-cached liveness probe and
/// crawl-state text; a true verdict is re-gated on FRESH reads by
/// `refresh_fts_if_crawl_settled` before anything writes.
pub(crate) fn fts_refresh_pending() -> bool {
    let Some((raw, state)) = crawl_state_raw_cached() else {
        return false;
    };
    let marker = std::fs::read_to_string(fts_refresh_marker_path()).unwrap_or_default();
    fts_refresh_due(&raw, &state, &marker, crawl_running_cached())
}

/// Pure form of `fts_refresh_pending` (raw crawl-state text and its parsed
/// `state`, vs marker text). `state` is passed in — not parsed here — so
/// the cached read can serve its verdict without a JSON parse.
fn fts_refresh_due(raw: &str, state: &str, marker: &str, crawler_alive: bool) -> bool {
    if raw == marker {
        return false; // this exact crawl state is already folded in
    }
    fts_refresh_settled(state, crawler_alive)
}

/// Fold rows written since the last FTS refresh into the index — exactly
/// once per settled crawl state. `EntityIndex::refresh_fts` runs LanceDB
/// `optimize(All)`, which not only adds unindexed rows to the FTS index but
/// also compacts fragments and prunes old dataset versions: running it
/// mid-crawl (the 30 s auto-ingest ticks, the per-batch `job_progress`
/// ingests) would re-compact a table the crawler is still appending to and
/// churn dataset versions under readers — hence the not-while-running gate
/// and the marker that makes it once per crawl state, not once per ingest.
/// A failed optimize is logged and NOT marked: unindexed rows remain
/// searchable (LanceDB FTS scans indexed and unindexed rows in parallel),
/// only slower, so the refresh retries on a later index touch instead of
/// failing the tool call that carried the ingest.
/// Caller must hold the store's writer lock (both ingest paths do).
fn refresh_fts_if_crawl_settled(index: &bite_index::EntityIndex) {
    let Some(raw) = crawl_state_raw() else {
        // seed the None verdict too — the gate would otherwise re-read the
        // absent file for a full TTL after every writer-side check
        seed_crawl_state_cache(None);
        return;
    };
    // seed the gate's cache with the text this fresh read saw (and reuse
    // its parsed state below): the read-only gate then agrees with the
    // fold immediately instead of serving the pre-fold text — and
    // re-taking the writer lock for a fold that already happened — for
    // up to one TTL after every settle
    let Some((raw, state)) = seed_crawl_state_cache(Some(raw)) else {
        return;
    };
    let marker = std::fs::read_to_string(fts_refresh_marker_path()).unwrap_or_default();
    if !fts_refresh_due(&raw, &state, &marker, crawl_running_cached()) {
        return;
    }
    match index.refresh_fts() {
        Ok(()) => {
            // mark exactly the state we optimized for — if a new crawl
            // started meanwhile, its state text differs and stays pending.
            // 0600 from creation: the marker is a verbatim copy of the
            // crawl-state text.
            bite_core::fsops::write_private(&fts_refresh_marker_path(), raw.as_bytes()).ok();
        }
        Err(e) => {
            eprintln!("bite-index: post-crawl FTS refresh failed: {e}");
            record_index_error("fts-refresh", &e.to_string());
        }
    }
}

/// Post-settle FTS refresh for callers NOT holding the writer lock (the
/// `with_index` tool path): gate on the cheap checks first, then take the
/// writer lock so the optimize serializes against concurrent ingests —
/// Busy just means another writer (another process, or this server's own
/// `ingest_pending`) owns the table right now and will get its own chance.
pub(crate) fn refresh_fts_after_settled_crawl(index: &bite_index::EntityIndex) {
    if !fts_refresh_pending() {
        return;
    }
    let Ok(_writer) = index.lock_writer() else {
        return;
    };
    refresh_fts_if_crawl_settled(index);
}

/// Ingest any staged JSONL batches. Cheap when nothing is pending.
pub fn ingest_pending() -> Result<Value, BiteError> {
    let _pending = IngestPendingGuard::acquire();
    let staging = staging();
    with_index(|index| {
        // writer lock is per-ingest: a busy lock just means another writer
        // (another process, or this server's own auto-ingest / FTS refresh /
        // overlapping ingest — the flock belongs to the open lock file)
        // owns the table — skip and let the next poll pick it up.
        // The guard is bound for the REST of the closure, so the merge-inserts
        // and the FTS optimize below run under it: a guard scoped to the
        // match arm was released before the ingest, and an `index_wipe`,
        // `index_forget` or second ingest (this server's or another
        // process's) could then take the lock mid-ingest and write the same
        // table (or delete a batch this pass is still reading).
        let _writer = match index.lock_writer() {
            Err(bite_index::LockError::Busy) => {
                crate::jobs::set_pending_batches(pending_batches());
                return Ok(
                    json!({ "skipped": "writer busy", "pending_batches": pending_batches() }),
                );
            }
            Err(e) => {
                return Err(BiteError::from(BridgeError::new(
                    "index_lock_error",
                    e.to_string(),
                )));
            }
            Ok(guard) => guard,
        };
        let report = bite_index::ingest_staged_reported(
            index,
            &staging,
            &read_purge_scopes(&purge_scopes_path()),
            ingest_options(),
        )
        .map_err(|e| BridgeError::new("index_ingest_failed", e.to_string()))?;
        if report.batches > 0 {
            refresh_fts_if_crawl_settled(index);
        }
        crate::jobs::set_pending_batches(pending_batches());
        let mut out = json!({
            "batches_ingested": report.batches,
            "rows": report.rows,
            "quarantined": report.quarantined,
        });
        // only visible when it actually happened — a standing 0 on every
        // healthy poll is noise an agent has to read past
        if report.skipped_purged > 0 {
            out["skipped_purged"] = json!(report.skipped_purged);
        }
        // rows a removal record deleted (dec-0zw4ws), likewise only when any
        if report.removed > 0 {
            out["removed"] = json!(report.removed);
        }
        if report.skipped_malformed > 0 {
            out["skipped_malformed"] = json!(report.skipped_malformed);
        }
        // most callers discard this output (`let _ =` / `.ok()`), so the
        // skip must ALSO reach `index_status` — the process-local
        // `last_errors` note and the durable `ingest-stats.json` record
        record_skipped_malformed(&report);
        Ok(out)
    })
}

/// Top-level batch files — the ONLY ones auto-ingest reads (`ingest_staged`
/// scans the staging dir's top level; `quarantine/` is never ingested).
pub(crate) fn staged_batches() -> usize {
    staged_batch_count_in(&staging())
}

/// Quarantined (poison) batches — never auto-ingested; operators must
/// inspect them.
fn quarantined_batches() -> usize {
    staged_batch_count_in(&staging().join("quarantine"))
}

/// Batches waiting for ingest — including quarantined ones, so operators
/// can see stuck files from index_status instead of discovering them by
/// rummaging through the data dir.
fn pending_batches() -> usize {
    staged_batches() + quarantined_batches()
}

/// The sources `coverage` lists: Mail, then every mirror. Notes and
/// Messages are listed from the start, so the list keeps one shape when
/// their mirrors land; until then no record holds them, and they read
/// `never_crawled`.
const SOURCES: [&str; 6] = [
    "mail",
    "calendar",
    "reminders",
    "contacts",
    "notes",
    "messages",
];

/// How far back the index reaches: the horizon every full crawl covers
/// (the worker's `fullCrawlHorizonDays`).
pub const MAIL_HORIZON_MS: u64 = 365 * 86_400_000;

/// How long a complete index stays complete while its next pass runs
/// (dec-5av4k8): four refresh intervals, one hour. A Mail watermark and a
/// mirror's last sync younger than this count as current during a live
/// pass that follows a complete one; past it, a pass has been missed.
pub const COMPLETE_HOLD_MS: u64 = 4 * crate::daemon::CRAWL_DUE_MS;

/// The states a worker writes while it is alive. Every other state in the
/// file is one a crawl ended with, or a label a mirror's skip leaves for a
/// moment.
fn is_live_crawl_state(state: &str) -> bool {
    matches!(state, "running" | "waiting_mail")
}

/// A source as the person behind the reader names its app.
fn app_name(source: &str) -> &'static str {
    match source {
        "mail" => "Mail",
        "calendar" => "Calendar",
        "reminders" => "Reminders",
        "contacts" => "Contacts",
        "notes" => "Notes",
        "messages" => "Messages",
        _ => "the app",
    }
}

/// The crawl state file as read: `None` when there is none, and a value
/// that names no state when there is one that cannot be read or parsed.
/// A tick is told the first from the second, and so is the status.
fn crawl_state_file() -> Option<Value> {
    let path = bite_core::config::data_dir().join("crawl-state.json");
    match crate::daemon::read_state_file(&path) {
        Ok(text) => {
            Some(serde_json::from_slice(&text).unwrap_or_else(|_| json!({ "state": "unknown" })))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(json!({ "state": "unknown" })),
    }
}

pub fn status() -> Result<Value, BiteError> {
    with_index(|index| {
        let stats = index
            .stats()
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        let agent = crate::login_item::agent_status();
        let last_errors = LAST_INDEX_ERRORS.lock().unwrap().clone();
        // Read from the file at every call, not the process's cache: a
        // `bite mcp` server outlives a `bite config set` (dec-ksw310).
        let exclusion = bite_core::config::excluded_sources();
        let mut out = status_json(StatusParts {
            stats: &stats,
            staged: staged_batches(),
            quarantined: quarantined_batches(),
            crawl_state: crawl_state_file(),
            alive: live_crawler_pid_cached().is_some(),
            jobs: crate::jobs::snapshot(),
            last_errors: &last_errors,
            agent: &agent,
            beat: crate::daemon::read_heartbeat(&crate::daemon::heartbeat_path()),
            failure_backoff_ms: crate::daemon::backoff_cap_ms(),
            access_granted_ms: crate::daemon::read_access_granted(
                &crate::daemon::access_granted_path(),
            ),
            uid: crate::login_item::euid(),
            rebuilt: rebuilt_now(),
            excluded: &exclusion.sources,
            config_unreadable: exclusion.unreadable,
            no_body: no_body_remembered(&bite_core::config::data_dir()),
            now_ms: now_ms(),
        });
        // the durable skip record outlives the `last_errors` note above
        add_durable_skips(&mut out, &current_skip_record());
        // Recorded purge scopes: an agent wondering why a container never
        // indexes needs to see WHY here — otherwise durable skipping looks
        // exactly like a broken crawl. Only present when scopes exist.
        out = with_purge_scopes(out, &read_purge_scopes(&purge_scopes_path()));
        Ok(out)
    })
}

/// `purge_scopes` on the status: only when scopes are recorded.
fn with_purge_scopes(mut out: Value, scopes: &[bite_index::PurgeScope]) -> Value {
    if !scopes.is_empty() {
        out["purge_scopes"] = json!(scopes
            .iter()
            .map(|s| json!({
                "app": s.app,
                "container": s.container,
                "recorded_ms": s.recorded_ms,
            }))
            .collect::<Vec<_>>());
    }
    out
}

/// The already-fetched pieces `status_json` assembles. Each is passed in
/// separately so no probe runs inside the assembly, and every row of the
/// output is table-testable.
struct StatusParts<'a> {
    stats: &'a bite_index::IndexStats,
    /// Top-level staged batch files.
    staged: usize,
    /// Quarantined batch files.
    quarantined: usize,
    /// The crawl state file as read (`crawl_state_file`): `None` when
    /// there is none.
    crawl_state: Option<Value>,
    /// Whether a live crawler owns the pidfile.
    alive: bool,
    jobs: Value,
    last_errors: &'a [String],
    /// The indexer's login item, as `login_item` read it: whether an agent
    /// is registered, and whether the daemon that wrote the heartbeat is
    /// still up.
    agent: &'a crate::login_item::AgentStatus,
    /// The heartbeat a daemon last wrote, when one ever did.
    beat: Option<crate::daemon::Heartbeat>,
    /// `auto_refresh_hours` in ms: the most a failing crawl is left alone.
    failure_backoff_ms: u64,
    /// When a probe last found access granted (`access-granted`), which
    /// lifts a block it postdates.
    access_granted_ms: Option<u64>,
    /// The account's uid, for the line that asks launchd why.
    uid: u32,
    /// The last time the daemon rebuilt a store it could not open, when
    /// it ever did (`index-rebuilt.json`).
    rebuilt: Option<Rebuilt>,
    /// The sources the config leaves out of the index (`index_exclude`,
    /// as `excluded_sources` reads the config; dec-ksw310): all five when
    /// `config_unreadable`.
    excluded: &'a [String],
    /// config.toml is there and cannot be read as TOML, so every optional
    /// source is left out until it is fixed (int-qb8863#ac4).
    config_unreadable: bool,
    /// `index rebuild --no-body` is remembered (asm-zzzgf9): every crawl
    /// leaves Mail's bodies out until a rebuild without it.
    no_body: bool,
    now_ms: u64,
}

/// Pure assembly of the `index_status` JSON from already-fetched pieces
/// (unit-testable; nothing here reads a file or probes a process). The
/// present comes first: `crawl` is a live crawl or `idle`, and what a dead
/// crawl left is history under `last_crawl`. `coverage`, `indexer` and
/// `hint` say what is current, what the daemon does next and what a person
/// can fix. `last_errors` surfaces exactly when non-empty, and `hint` only
/// when there is something to do, so healthy output stays key-stable.
fn status_json(parts: StatusParts<'_>) -> Value {
    let seen = crate::daemon::seen_from_state(parts.crawl_state.as_ref());
    let input = tick_input(&parts, &seen);
    let (crawl, last_crawl) = crawl_json(&parts, &seen);
    let live = parts.alive.then(|| crawl["state"].as_str()).flatten();
    let coverage = coverage_json(&parts, &seen, live);
    let indexer = indexer_status_json(&parts, &input);
    let pending = parts.staged + parts.quarantined;
    let mut base = json!({
        "total": parts.stats.total,
        "per_app": parts.stats.per_app.iter().map(|(a, n)| json!({"app": a, "rows": n})).collect::<Vec<_>>(),
        "newest_updated_ms": parts.stats.newest_updated_ms,
        "fts_indexed": parts.stats.fts_indexed,
        "pending_batches": pending,
        "crawl": crawl,
        "coverage": coverage,
        "indexer": indexer,
        "mail_disk": mail_disk_from_state(parts.crawl_state.as_ref(), parts.now_ms),
        "jobs": parts.jobs,
    });
    if let Some(last) = last_crawl {
        base["last_crawl"] = last;
    }
    if let Some(rebuilt) = rebuilt_json(parts.rebuilt.as_ref(), parts.now_ms) {
        base["rebuilt"] = rebuilt;
    }
    // Only while the choice is remembered, as `purge_scopes` only when any.
    if parts.no_body {
        base["mail_bodies"] = json!("off");
    }
    if let Some(hint) = status_hint(&parts, &seen, &input, &base) {
        base["hint"] = json!(hint);
    }
    // background failures are only visible here — the auto-ingest / FTS
    // paths never fail the tool call that carried them
    if !parts.last_errors.is_empty() {
        base["last_errors"] = json!(parts
            .last_errors
            .iter()
            .map(|error| scrub(error, 240))
            .collect::<Vec<_>>());
    }
    base
}

/// What a tick would read now, for the status to ask the daemon's own
/// rules (dec: one reading, shared by `decide` and the status).
fn tick_input<'a>(
    parts: &StatusParts<'a>,
    seen: &'a crate::daemon::Seen,
) -> crate::daemon::TickInput<'a> {
    crate::daemon::TickInput {
        crawl_state: &seen.state,
        bulk_job: seen.bulk,
        crawler_alive: parts.alive,
        last_completed_ms: seen.last_completed_ms,
        backfill_pending: crate::daemon::backfill_pending(seen),
        updated_at_ms: seen.updated_at_ms,
        now_ms: parts.now_ms,
        // The state's counter, with the attempts only the heartbeat heard
        // of: silent endings and failed installs of the worker. Before any
        // daemon started a crawl here, the state's counter is left out, as
        // the tick leaves it (int-02pcn1).
        failures: crate::daemon::failures_for_gating(
            seen.failures,
            parts.beat.as_ref().map_or(0, |beat| {
                beat.silent_failures.saturating_add(beat.install_failures)
            }),
            crate::daemon::first_try(parts.beat.as_ref()),
        ),
        failure_backoff_ms: parts.failure_backoff_ms,
        staged: parts.staged,
        last_spawn_ms: parts
            .beat
            .as_ref()
            .and_then(|beat| crate::daemon::trusted_crawl_started(beat, parts.now_ms)),
        blocked_reason: seen.reason.as_deref(),
        access_granted_ms: parts.access_granted_ms,
    }
}

/// The state a crawl state file names: its `state`, or `unknown` when the
/// file is not what a worker writes.
fn crawl_state_name(file: Option<&Value>) -> &str {
    file.and_then(|file| file.get("state"))
        .and_then(Value::as_str)
        .filter(|state| !state.is_empty())
        .unwrap_or("unknown")
}

/// What a crawl state file says of one crawl, under `crawl` while a worker
/// is alive and under `last_crawl` when it is what a dead one left. Every
/// key is always there (`crawl_json` adds a block's two tokens).
fn crawl_detail(file: Option<&Value>, state: &str, age_ms: Option<u64>, bulk: bool) -> Value {
    let field = |key: &str| {
        file.and_then(|file| file.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    // The window is the worker's diagnostic label and reaches every client:
    // it is cut and stripped of anything that names a local path, and a
    // bulk job's, which can name a mailbox and an account, is not shown.
    let window = match field("window") {
        Value::String(text) if !bulk => json!(scrub(&text, 240)),
        _ => Value::Null,
    };
    json!({
        "state": state,
        "job_id": field("job_id"),
        "window": window,
        "updated_at": field("updated_at"),
        "age_ms": age_ms,
        "failures": field("failures"),
        "processed": field("processed"),
        "found": field("found"),
    })
}

/// `crawl` and `last_crawl` (int-6e1r07#ac1). With no crawler alive the
/// crawl is `idle`, nothing more, and the leftover state is history under
/// `last_crawl`, with its age. With a crawler alive its state is the
/// present: until it has written, the file still holds the previous
/// crawl's last word, which is not what is happening, so a state a live
/// worker does not write reads as the `running` it is.
fn crawl_json(parts: &StatusParts<'_>, seen: &crate::daemon::Seen) -> (Value, Option<Value>) {
    let file = parts.crawl_state.as_ref();
    if !parts.alive {
        let last = file.map(|file| {
            let mut last = crawl_detail(
                Some(file),
                crawl_state_name(Some(file)),
                seen.updated_at_ms.map(|at| parts.now_ms.saturating_sub(at)),
                seen.bulk,
            );
            // A `blocked` state adds its `reason` and `probe`, each only when
            // it is a token (`seen_from_state` reads nothing else, and reads
            // them for no other state: dec-39q2g1).
            for (key, token) in [("reason", &seen.reason), ("probe", &seen.probe)] {
                if let Some(token) = token {
                    last[key] = json!(token);
                }
            }
            last
        });
        return (json!({ "alive": false, "state": "idle" }), last);
    }
    let name = crawl_state_name(file);
    let state = if is_live_crawl_state(name) {
        name
    } else {
        "running"
    };
    let age_ms = if is_live_crawl_state(name) {
        seen.updated_at_ms.map(|at| parts.now_ms.saturating_sub(at))
    } else {
        None
    };
    // A state the live worker has not written yet is the previous crawl's:
    // none of its fields is the present either (int-6e1r07#ac1).
    let mut crawl = if is_live_crawl_state(name) {
        crawl_detail(file, state, age_ms, seen.bulk)
    } else {
        crawl_detail(None, state, age_ms, false)
    };
    crawl["alive"] = json!(true);
    (crawl, None)
}

/// `coverage`: each source with its rows, whether it is synced and, when
/// it is not, the one reason why (int-6e1r07#ac2), and `complete`, true
/// when every source is synced (int-6e1r07#ac3). Mail is synced when its
/// watermark is within the refresh interval of now and its backfill has
/// reached the horizon; a mirror when its entry in the latest pass's
/// `mirrors` record says so.
///
/// A source the config leaves out (dec-ksw310) reads `excluded` with the
/// rows it still holds, and counts neither way toward `complete`: the
/// config is the truth, whatever the last pass wrote for it. An entry that
/// reads `excluded` for a source the config no longer leaves out was
/// written before the setting was lifted and holds nothing: it reads as no
/// entry (`never_crawled`), or `pending` while a pass is alive to reach it.
///
/// `complete` alone is held across a delta pass (dec-5av4k8,
/// int-gmrvvh#ac7): while `complete_pass_held` says a live crawl follows a
/// complete pass, Mail counts as current, and a mirror that reads
/// `pending` counts as the state it had in the last pass that finished
/// (`synced_before_this_pass`). Each source's own `synced` and `reason`
/// still say the present (`crawling`, `pending`).
fn coverage_json(parts: &StatusParts<'_>, seen: &crate::daemon::Seen, live: Option<&str>) -> Value {
    let rows = |source: &str| {
        parts
            .stats
            .per_app
            .iter()
            .find(|(app, _)| app == source)
            .map_or(0, |(_, rows)| *rows)
    };
    let record = parts
        .crawl_state
        .as_ref()
        .and_then(|file| file.get("mirrors"))
        .and_then(Value::as_object);
    let held = complete_pass_held(parts.alive, seen, parts.now_ms);
    let mut mail = mail_coverage(parts.stats, seen, parts.now_ms, live, rows("mail"));
    let (source, source_reason) = mail_source_of(parts.crawl_state.as_ref());
    mail["source"] = json!(source);
    mail["source_reason"] = json!(source_reason);
    let mut complete = held || mail["synced"].as_bool() == Some(true);
    let mut coverage = serde_json::Map::new();
    coverage.insert("mail".to_string(), mail);
    for source in &SOURCES[1..] {
        if parts.excluded.iter().any(|excluded| excluded == source) {
            coverage.insert(
                source.to_string(),
                json!({ "rows": rows(source), "synced": false, "reason": "excluded" }),
            );
            continue;
        }
        let entry = record.and_then(|record| record.get(*source));
        let left_out = entry.is_some_and(|entry| {
            entry.get("synced").and_then(Value::as_bool) != Some(true)
                && entry.get("reason").and_then(Value::as_str) == Some("excluded")
        });
        let reason = if left_out {
            Some(
                if parts.alive {
                    "pending"
                } else {
                    "never_crawled"
                }
                .to_string(),
            )
        } else {
            mirror_reason(entry, parts.alive, parts.now_ms)
        };
        complete &= match reason.as_deref() {
            None => true,
            Some("pending") if held => synced_before_this_pass(entry, parts.now_ms),
            Some(_) => false,
        };
        coverage.insert(
            source.to_string(),
            json!({ "rows": rows(source), "synced": reason.is_none(), "reason": reason }),
        );
    }
    coverage.insert("complete".to_string(), json!(complete));
    Value::Object(coverage)
}

/// Is `at_ms` under `COMPLETE_HOLD_MS` old? A stamp further ahead of now
/// than one interval was written by a wrong clock and says nothing
/// (dec-cr94ew); a nearer one is read as now.
fn within_complete_hold(at_ms: Option<u64>, now_ms: u64) -> bool {
    at_ms.is_some_and(|at| {
        at <= now_ms.saturating_add(crate::daemon::CRAWL_DUE_MS)
            && now_ms.saturating_sub(at) < COMPLETE_HOLD_MS
    })
}

/// Whether `complete` is held across the pass that is running
/// (dec-5av4k8): a crawler is alive, the pass before it completed (a Mail
/// watermark, with the backfill at the horizon) and that watermark is
/// under an hour old. A live crawl inside that hour is the next pass, or
/// the one that stamped the watermark finishing its mirrors: Mail is caught
/// up to the watermark either way, so no start stamp is read for it (a
/// crawl a server or `index rebuild` started leaves none in the heartbeat).
/// Past the hour with no completed pass, or with nothing alive, nothing is
/// held. Pure: a function of the crawl state, the liveness and the clock.
fn complete_pass_held(alive: bool, seen: &crate::daemon::Seen, now_ms: u64) -> bool {
    alive
        && !crate::daemon::backfill_pending(seen)
        && within_complete_hold(seen.last_completed_ms, now_ms)
}

/// Whether a mirror whose entry reads `pending` during a held pass synced
/// in the pass before it. The worker's `begin` writes `pending` over every
/// entry when a pass starts, so the last finished entry is gone; what
/// survives is its `watermark_ms`, the start of the last pass in which the
/// mirror synced, carried unchanged across the `pending` (dec-agt5y6). A
/// `watermark_ms` under an hour old says it synced within the hour that
/// holds `complete`; none, or an older one, says it did not, and
/// `complete` turns false. (`at_ms` of a `pending` entry is this pass's
/// start, and dates nothing before it.)
fn synced_before_this_pass(entry: Option<&Value>, now_ms: u64) -> bool {
    let watermark_ms = entry
        .and_then(|entry| entry.get("watermark_ms"))
        .and_then(Value::as_u64);
    within_complete_hold(watermark_ms, now_ms)
}

/// `coverage.mail`: synced when the watermark is within the refresh
/// interval of now and the backfill has reached the horizon (dec-0s3jhm),
/// and else the one reason why: a crawl that is alive (`crawling`, or
/// `waiting_mail`), a crawl left `blocked` (its reason, `needs_permission`
/// or `mail_not_running`, or `unknown` when it names no token), a dead
/// crawl left waiting for Mail (`waiting_mail`) or failed (`crawl_failed`;
/// a bulk job's failed state says nothing about crawls), no watermark
/// (`never_crawled`), a fresh watermark over a backfill that has windows
/// left (`backfill_pending`), and anything else `stale`. The cause comes
/// before `never_crawled`: a first crawl waiting for Mail says so. The
/// oldest and newest indexed time, the backfill's edge and the horizon are
/// for the reader: whether the index reaches back that far. `backfill_gaps`
/// is how many backfill windows the retry cap crossed with a mailbox that
/// could not be read (dec-pr2064), 0 when none: a gap does not hold
/// `synced` back, since the backfill did reach the horizon, and so
/// `coverage.complete` stays true with gaps (int-qb8863#ac2); the hint says
/// them last, after everything else.
fn mail_coverage(
    stats: &bite_index::IndexStats,
    seen: &crate::daemon::Seen,
    now_ms: u64,
    live: Option<&str>,
    rows: usize,
) -> Value {
    let watermark_ms = seen.last_completed_ms;
    let fresh = crate::daemon::watermark_fresh(now_ms, watermark_ms);
    let synced = fresh && !crate::daemon::backfill_pending(seen);
    let reason = if synced {
        None
    } else if live.is_some() {
        Some(if live == Some("waiting_mail") {
            "waiting_mail"
        } else {
            "crawling"
        })
    } else if seen.state == "blocked" {
        Some(seen.reason.as_deref().unwrap_or("unknown"))
    } else if seen.state == "waiting_mail" {
        Some("waiting_mail")
    } else if seen.state == "failed" && !seen.bulk {
        Some("crawl_failed")
    } else if watermark_ms.is_none() {
        Some("never_crawled")
    } else if fresh {
        Some("backfill_pending")
    } else {
        Some("stale")
    };
    json!({
        "rows": rows,
        "synced": synced,
        "reason": reason,
        "watermark_ms": watermark_ms,
        "watermark_age_ms": watermark_ms.map(|at| now_ms.saturating_sub(at)),
        "newest_ms": stats.mail_newest_updated_ms,
        "oldest_ms": stats.mail_oldest_updated_ms,
        "horizon_ms": now_ms.saturating_sub(MAIL_HORIZON_MS),
        "backfill_edge_ms": seen.backfill_edge_ms,
        "backfill_complete": seen.backfill_complete,
        "backfill_gaps": seen.backfill_gaps.len(),
    })
}

/// `coverage.mail.source` and `source_reason` (int-20h904#ac3, #ac5;
/// dec-nnrtcj): how the last pass over all of Mail read it, from the crawl
/// state's `mail_source`, `disk` or `apple_events`, and None when the file,
/// the key or a known word is missing (a worker older than the disk pass).
/// The reason is the `mail_source_reason` token the worker writes when an
/// Apple Events pass ran because the disk could not be used; None for a
/// disk pass, with no key, or for anything that is not a token. Pure.
fn mail_source_of(state: Option<&Value>) -> (Option<&'static str>, Option<&str>) {
    let source = state
        .and_then(|state| state.get("mail_source"))
        .and_then(Value::as_str)
        .and_then(|word| {
            ["disk", "apple_events"]
                .into_iter()
                .find(|known| *known == word)
        });
    let reason = (source == Some("apple_events"))
        .then(|| state?.get("mail_source_reason")?.as_str())
        .flatten()
        .filter(|reason| is_reason_token(reason));
    (source, reason)
}

/// Why a mirror is not synced, from its entry in the crawl state's
/// `mirrors` record: `None` when it is synced. No entry is `never_crawled`.
/// A `pending` entry belongs to a pass: one that is alive has not reached
/// the mirror yet, and one that is dead ended before it (`not_reached`).
/// A synced entry with no crawl alive is `stale` once it is older than
/// the refresh interval, the way Mail's watermark is: a mirror nobody has
/// synced for days is not current. Any other reason is the mirror's own
/// word, passed through when it is a plain token (lowercase letters and
/// underscores, at most 32), so a reason this build does not know still
/// reaches the reader, and anything else reads `unknown`.
fn mirror_reason(entry: Option<&Value>, crawl_alive: bool, now_ms: u64) -> Option<String> {
    let Some(entry) = entry else {
        return Some("never_crawled".to_string());
    };
    if entry.get("synced").and_then(Value::as_bool) == Some(true) {
        let at_ms = entry.get("at_ms").and_then(Value::as_u64);
        let old = at_ms.is_some_and(|at| {
            now_ms.saturating_sub(at) > crate::daemon::CRAWL_DUE_MS && at <= now_ms
        });
        return (!crawl_alive && old).then(|| "stale".to_string());
    }
    match entry.get("reason").and_then(Value::as_str) {
        Some(reason) if !reason.is_empty() => Some(match (reason, crawl_alive) {
            ("pending", false) => "not_reached".to_string(),
            (reason, _) if is_reason_token(reason) => reason.to_string(),
            _ => "unknown".to_string(),
        }),
        _ => Some("never_crawled".to_string()),
    }
}

/// A reason a mirror or a blocked crawl may name: `[a-z_]{1,32}`.
pub(crate) fn is_reason_token(reason: &str) -> bool {
    (1..=32).contains(&reason.len()) && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// The four words that say whether Mail's own database can be read on
/// disk (dec-bjyev8, dec-sq1dyx), as the worker's probe writes them.
pub(crate) const MAIL_DISK_STATES: [&str; 4] =
    ["ready", "no_access", "not_found", "unknown_schema"];

/// `value` as one of `MAIL_DISK_STATES`, or None for anything else: a
/// missing key, another type, or a word this build does not know. The
/// token is all that is passed on, so nothing the file holds besides it
/// (a path, an account) can reach a client (dec-8rh1vh). Pure.
pub(crate) fn mail_disk_token(value: Option<&Value>) -> Option<&'static str> {
    let word = value?.as_str()?;
    MAIL_DISK_STATES
        .iter()
        .copied()
        .find(|token| *token == word)
}

/// How long what the worker saw of Mail's database stays news: the worker
/// probes at the start of every pass and stamps the token with
/// `mail_disk_at_ms`, so a stamp older than this (four crawl intervals)
/// says the indexer has not looked lately, and its token is not shown.
pub(crate) const MAIL_DISK_FRESH_MS: u64 = 60 * 60_000;

/// What the crawl state says the indexer's worker saw of Mail's database
/// when its last pass began (`mail_disk`, dec-7hgssw): one token, while its
/// `mail_disk_at_ms` stamp is fresh. None with no file, no key, a word
/// outside the four, or a stamp that is missing, not a whole number, older
/// than `MAIL_DISK_FRESH_MS`, or more than one crawl interval ahead of the
/// clock (a wrong clock, dec-cr94ew): a token nobody vouches for now is
/// unknown, so neither the hint nor `bite doctor --fix` acts on it. Pure.
pub(crate) fn mail_disk_from_state(state: Option<&Value>, now_ms: u64) -> Option<&'static str> {
    let state = state?;
    let at_ms = state.get("mail_disk_at_ms")?.as_u64()?;
    let fresh = at_ms <= now_ms.saturating_add(crate::daemon::CRAWL_DUE_MS)
        && now_ms.saturating_sub(at_ms) <= MAIL_DISK_FRESH_MS;
    fresh.then(|| mail_disk_token(state.get("mail_disk")))?
}

/// The hint for what the indexer saw of Mail's database (int-bc6pqk#ac3),
/// asked only when nothing else claims the hint: a fallback to Apple
/// Events is not a problem, so it never pushes a fix aside. `ready`,
/// `not_found` and no token have none. No path, account or mailbox.
fn mail_disk_hint(token: Option<&str>) -> Option<&'static str> {
    match token? {
        "no_access" => Some(
            "Mail reads can be much faster: add the `bite` that `bite daemon status` names \
             under `program` to System Settings > Privacy & Security > Full Disk Access \
             (`bite doctor --fix` opens the pane); nothing breaks without it",
        ),
        "unknown_schema" => Some(
            "Mail's database has a layout this bite does not know: `bite doctor --mail-disk` \
             prints its table and column names and counts (no mail) to share",
        ),
        _ => None,
    }
}

/// The heartbeat's fields for `indexer` when no tick ever wrote one: all
/// there, all null, so a reader sees one shape on a fresh install.
fn no_heartbeat_json() -> Value {
    json!({
        "last_tick_ms": null,
        "age_ms": null,
        "action": null,
        "pid": null,
        "version": null,
        "crawl_started_ms": null,
        "silent_failures": null,
        "detail": null,
        "alive": false,
    })
}

/// `indexer` (int-6e1r07#ac4): always there. The heartbeat's fields and
/// `alive` as before; `installed`; `state`, which is the login item's word
/// when no daemon is alive (`unavailable`, `not_installed`, `starting`,
/// `not_running`) and the daemon's own when one is (`idle`, `running`,
/// `blocked`, `backoff`, see `daemon_state`); `by_hand`, when the daemon
/// that is alive was not started by launchd; and `next`, what the daemon
/// does from here, or `wait` when none is alive to do anything.
fn indexer_status_json(parts: &StatusParts<'_>, input: &crate::daemon::TickInput<'_>) -> Value {
    use crate::login_item::State;

    let agent = parts.agent;
    let beat = parts.beat.as_ref();
    let mut indexer = match beat {
        Some(beat) => crate::daemon::indexer_json(beat, agent.alive, parts.now_ms),
        None => no_heartbeat_json(),
    };
    // A tick that could not do what it decided says so in its detail.
    let tick_failed = beat
        .and_then(|beat| beat.detail.get("error"))
        .is_some_and(|error| !error.is_null());
    if let Some(Value::String(error)) = indexer.pointer("/detail/error") {
        let error = scrub(error, 240);
        indexer["detail"]["error"] = json!(error);
    }
    // The crawl worker's install (dec-2bv5fr), a word only: anything else a
    // heartbeat holds there reads `unknown`.
    let install = install_word(beat);
    if let Some(word) = install {
        indexer["detail"]["install"] = json!(word);
    }
    indexer["installed"] = json!(agent.installed);
    indexer["by_hand"] = json!(crate::login_item::run_by_hand(agent.alive, beat));
    // An install that failed is a block: no crawl starts until a worker
    // this bite builds is in place, which `bite install-helper` says how.
    let install_failed = install == Some("failed");
    indexer["state"] = match agent.state {
        State::Unavailable => json!("unavailable"),
        State::NotInstalled => json!("not_installed"),
        State::Starting => json!("starting"),
        State::NotRunning => json!("not_running"),
        State::Running => json!(crate::daemon::daemon_state(
            input,
            tick_failed || install_failed
        )),
    };
    // While the worker is being installed, or could not be, no crawl is
    // scheduled: the next one waits for the worker. `installing` is that
    // wait, not a block (the state reads as the gates say, `idle` when a
    // crawl is due), and `detail.install` names it.
    indexer["next"] = if agent.alive && install.is_none() {
        crate::daemon::next_json(input, parts.now_ms)
    } else {
        crate::daemon::nothing_scheduled()
    };
    indexer
}

/// `detail.install` of the heartbeat: `installing`, `failed`, or `unknown`
/// for any other value; None when the heartbeat has none.
fn install_word(beat: Option<&crate::daemon::Heartbeat>) -> Option<&'static str> {
    match beat?.detail.get("install")? {
        Value::Null => None,
        Value::String(word) if word == "installing" => Some("installing"),
        Value::String(word) if word == "failed" => Some("failed"),
        _ => Some("unknown"),
    }
}

/// Text from a worker, a store or an OS error, made fit for every client
/// that reads the status: each word that names a file (it starts with `/`
/// or `~`, or holds two slashes) reads `<path>`, whitespace runs become
/// one space, and the whole is cut to `max` characters. A path with a space
/// in it (`Application Support`) falls apart into words, each of which
/// holds a slash or is harmless.
fn scrub(text: &str, max: usize) -> String {
    let mut words: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let bare =
            word.trim_matches(|c: char| matches!(c, '\'' | '"' | '(' | ')' | '`' | ',' | ';'));
        let path = bare.starts_with('/') || bare.starts_with('~') || bare.matches('/').count() >= 2;
        let word = if path { "<path>" } else { word };
        if word != "<path>" || words.last() != Some(&"<path>") {
            words.push(word);
        }
    }
    clip(&words.join(" "), max)
}

/// A reason as the worker wrote it, cut to `max` characters with an
/// ellipsis, so one long line cannot swallow the hint.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut clip: String = text.chars().take(max - 1).collect();
    clip.push('…');
    clip
}

/// `hint` (int-6e1r07#ac5): one string naming the first thing a person
/// can fix, in a fixed order, and `None` when nothing is left to fix. The
/// indexer's registration comes first, then what it runs into, then what
/// a source is missing, then what the crawls ran into, then the batches
/// that wait. No local path: the answer reaches every client.
fn status_hint(
    parts: &StatusParts<'_>,
    seen: &crate::daemon::Seen,
    input: &crate::daemon::TickInput<'_>,
    out: &Value,
) -> Option<String> {
    use crate::login_item::State;

    let agent = parts.agent;
    let by_hand = out["indexer"]["by_hand"].as_bool() == Some(true);
    match agent.state {
        State::Unavailable => {}
        // Nothing keeps the index current by itself until it is installed,
        // and a daemon someone runs by hand has to go first, or launchd's
        // copy gives way to it every few seconds.
        State::NotInstalled => {
            return Some(match agent.pid {
                Some(pid) => format!(
                    "the indexer is not installed, and the daemon that is running was started \
                     by hand (pid {pid}): stop it, then run `bite daemon install`"
                ),
                None => "the indexer is not installed, so the index is refreshed only when a \
                         client reads mail: run `bite daemon install`"
                    .to_string(),
            });
        }
        State::Starting => {}
        State::NotRunning => {
            return Some(format!(
                "the indexer is registered and nothing is running it: `launchctl print gui/{}/{}` \
                 says why; then `bite daemon uninstall` and `bite daemon install`",
                parts.uid,
                crate::login_item::LABEL
            ));
        }
        State::Running if by_hand => {
            return Some(
                "the daemon that is alive was started by hand, not by launchd, so launchd's \
                 own copy gives way to it every few seconds: stop it, or run \
                 `bite daemon uninstall`"
                    .to_string(),
            );
        }
        State::Running => {}
    }
    // The crawl worker cannot be installed (dec-2bv5fr): no crawl starts
    // until it is, and a person can see why from the install's own output.
    if agent.alive && install_word(parts.beat.as_ref()) == Some("failed") {
        return Some(
            "the crawl worker cannot be installed, so no crawl starts: run `bite install-helper \
             --force` and read its output; the indexer tries again by itself, waiting longer \
             after each failure"
                .to_string(),
        );
    }
    // What a source is missing. Mail's own waits and refusals have their
    // own words below, so it is not named here.
    let missing = |reasons: &[&str]| -> Vec<&'static str> {
        SOURCES[1..]
            .iter()
            .filter(|source| {
                out["coverage"][*source]["reason"]
                    .as_str()
                    .is_some_and(|reason| reasons.contains(&reason))
            })
            .map(|source| app_name(source))
            .collect()
    };
    let refused = missing(&["needs_permission", "read_failed"]);
    if !refused.is_empty() {
        return Some(format!(
            "{} did not sync in the last pass: access was refused or the read failed, so \
             `bite doctor --fix` opens the settings pane to grant it",
            refused.join(", ")
        ));
    }
    // Full Disk Access has no dialog: the person adds the program by hand.
    let no_disk_access = missing(&["full_disk_access"]);
    if !no_disk_access.is_empty() {
        return Some(format!(
            "{} needs Full Disk Access, which nothing can ask for: add the `bite` that \
             `bite daemon status` names under `program` (the crawl worker runs under it) in \
             System Settings > Privacy & Security > Full Disk Access, a pane `bite doctor \
             --fix` opens{}",
            no_disk_access.join(", "),
            leave_out(parts.excluded, &no_disk_access),
        ));
    }
    let timed_out = missing(&["timeout"]);
    if !timed_out.is_empty() {
        return Some(format!(
            "{} did not answer in time in the last pass, which a permission prompt nobody \
             answered does: `bite doctor --fix` opens the settings pane",
            timed_out.join(", ")
        ));
    }
    let closed = missing(&["app_not_running"]);
    if !closed.is_empty() {
        let (subject, it) = if closed.len() == 1 {
            ("it is", "it")
        } else {
            ("they are", "them")
        };
        return Some(format!(
            "open {}: {subject} not running, and bite never opens {it}; the next pass reads \
             {it}{}",
            closed.join(", "),
            leave_out(parts.excluded, &closed),
        ));
    }
    // What the crawls ran into.
    if !parts.alive && seen.state == "unknown" {
        return Some(format!(
            "the crawl state cannot be read: the indexer moves `crawl-state.json` aside by \
             itself once it has stayed unreadable for {} minutes, then crawls from scratch; if it \
             is still there after that, the data dir is not writable: move `crawl-state.json` out \
             of the data dir (`bite config path` names the folder) and run `bite index rebuild \
             --full`",
            crate::daemon::CRAWL_DUE_MS / 60_000
        ));
    }
    // config.toml cannot be read (int-qb8863#ac4): every optional source is
    // left out until it is fixed, since what the person left out cannot be
    // told. With the crawl state's own trouble: a file a person must mend.
    if parts.config_unreadable {
        return Some(
            "config.toml cannot be read, so Calendar, Reminders, Contacts, Notes and Messages \
             are left out until it is fixed: run `bite config get`"
                .to_string(),
        );
    }
    let waiting_for_mail = out["crawl"]["state"] == "waiting_mail"
        || (!parts.alive && out["last_crawl"]["state"] == "waiting_mail");
    if waiting_for_mail {
        return Some(
            "Mail is open and allowed but not answering the crawler: give it a moment, or quit \
             and reopen it; a crawl that waits 24 h gives up"
                .to_string(),
        );
    }
    // A crawl left `blocked` waits for a person, and its reason says for
    // what. The indexer probes again by itself, so no rebuild is needed
    // once the person has acted.
    if !parts.alive && seen.state == "blocked" {
        return Some(match seen.reason.as_deref() {
            Some("needs_permission") => format!(
                "the crawler is not allowed to automate Mail: run `bite doctor --fix`, which \
                 opens the Automation pane and has launchd ask as the indexer; crawls resume \
                 by themselves within about {} minutes of the grant",
                crate::daemon::NEEDS_PERMISSION_HOLD_MS / 60_000
            ),
            Some("mail_not_running") => format!(
                "Mail is not running, and bite never opens it: open Mail, and the indexer \
                 retries every {} minutes",
                crate::daemon::MAIL_NOT_RUNNING_HOLD_MS / 60_000
            ),
            _ => "the last crawl is blocked until a person acts: `bite doctor` says what, and \
                  `bite doctor --fix` opens the settings pane; then `bite index rebuild --full` \
                  starts a crawl now"
                .to_string(),
        });
    }
    // The daemon that is alive could not do what it decided. A daemon that
    // is gone has its last words in the heartbeat, which are history.
    if agent.alive {
        if let Some(error) = parts
            .beat
            .as_ref()
            .and_then(|beat| beat.detail.get("error"))
            .filter(|error| !error.is_null())
        {
            let error = match error {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            return Some(format!(
                "the indexer's last tick could not do what it decided: {}",
                scrub(&error, 160)
            ));
        }
    }
    // A bulk job shares the crawl state's writer, and its failure is not a
    // crawl's.
    if !parts.alive && !seen.bulk && out["last_crawl"]["state"] == "failed" {
        let window = out["last_crawl"]["window"]
            .as_str()
            .unwrap_or("no reason recorded");
        let window = clip(window, 160);
        return Some(format!(
            "the last crawl failed ({window}): `bite index rebuild --full` starts one now"
        ));
    }
    if out["indexer"]["state"] == "backoff" {
        return Some(format!(
            "{} crawls in a row failed, so the indexer waits longer before each new try \
             (`indexer.next` says until when): `bite index rebuild --full` starts one now",
            input.failures
        ));
    }
    // Whatever else blocks the indexer still needs a person, and says so.
    if out["indexer"]["state"] == "blocked" {
        return Some(
            "the indexer is blocked and needs a person: `bite doctor` says what is missing"
                .to_string(),
        );
    }
    // The store could not be opened and was rebuilt from scratch
    // (dec-sp347e): said after everything a person can act on, and only
    // until the index is complete again, so a person who wonders why it is
    // filling up again learns why, and that the old one is kept.
    if let Some(rebuilt) = parts.rebuilt.as_ref().filter(|rebuilt| {
        rebuilt.at_ms <= parts.now_ms.saturating_add(crate::daemon::CRAWL_DUE_MS)
            && parts.now_ms.saturating_sub(rebuilt.at_ms) <= REBUILT_SHOWN_MS
            && out["coverage"]["complete"] != true
    }) {
        let kept_as = rebuilt
            .kept_as
            .clone()
            .unwrap_or_else(|| format!("{CORRUPT_STORE_PREFIX}<ms>"));
        return Some(format!(
            "the index was rebuilt from scratch after it could not be opened, and the old one is \
             kept as `{kept_as}` in the data dir, safe to delete when it is not needed"
        ));
    }
    // The Mail backfill has windows left (dec-0s3jhm): the indexer walks
    // them one crawl after another by itself. A mailbox that fails on every
    // pass holds the edge where it is, which no rebuild helps with.
    if out["coverage"]["mail"]["reason"] == "backfill_pending" {
        let mut hint = "the index is catching up on older Mail by itself, up to 365 days back; if \
             `coverage.mail.backfill_edge_ms` has not moved for a day, a mailbox may be skipped \
             every time: `last_errors` in `bite index status` says which, and `bite doctor` is \
             the next step"
            .to_string();
        // The retry cap is counting at the edge (dec-pr2064): say how far,
        // and what the cap does next.
        if let Some((count, _)) = seen.backfill_skip.filter(|(count, edge)| {
            *count < crate::daemon::BACKFILL_SKIP_CAP && Some(*edge) == seen.backfill_edge_ms
        }) {
            hint.push_str(&format!(
                "; the oldest window left has ended with a mailbox skipped on {count} {} in a \
                 row, and at {} it is crossed and recorded as a gap",
                if count == 1 { "crawl" } else { "crawls" },
                crate::daemon::BACKFILL_SKIP_CAP
            ));
        }
        return Some(hint);
    }
    // What waits for the index.
    if parts.staged > 0 {
        let mut hint = if agent.alive {
            format!(
                "{} staged batches go into the index at the indexer's next tick",
                parts.staged
            )
        } else {
            format!(
                "{} staged batches will be ingested automatically on your next index call",
                parts.staged
            )
        };
        if parts.quarantined > 0 {
            hint.push_str(&format!(
                "; {} quarantined batches need inspection (batches/quarantine/)",
                parts.quarantined
            ));
        }
        return Some(hint);
    }
    if parts.quarantined > 0 {
        return Some(format!(
            "{} quarantined batches need inspection (batches/quarantine/)",
            parts.quarantined
        ));
    }
    // Windows the retry cap crossed (dec-pr2064, int-qb8863#ac2): the
    // backfill finished, and the older Mail of a mailbox that could not be
    // read while they were crawled is not in the index. Last, after the
    // batches: nothing here is a person's to fix but a fresh try, and by
    // now the crawls that followed may be clean, so no list of errors is
    // pointed to. No mailbox or account is named.
    let gaps = seen.backfill_gaps.len();
    if gaps > 0 {
        let (windows, were, they, them) = if gaps == 1 {
            ("window", "was", "it", "it")
        } else {
            ("windows", "were", "they", "them")
        };
        return Some(format!(
            "{gaps} {windows} of older Mail {were} crossed because a mailbox could not be read \
             while {they} {were} crawled: that mail is not indexed; `bite index rebuild --full` \
             tries {them} again"
        ));
    }
    // What the indexer saw of Mail's own database (int-bc6pqk#ac3): after
    // everything else, since Mail is read through Apple Events without it.
    mail_disk_hint(out["mail_disk"].as_str()).map(str::to_string)
}

/// What a source's hint adds for the sources it names (dec-ksw310): the
/// setting that leaves them out of the index, as one command that keeps
/// what the config already leaves out. Empty when none of `apps` (app
/// names, as `app_name` gives them) can be left out.
fn leave_out(excluded: &[String], apps: &[&str]) -> String {
    let named: Vec<&str> = SOURCES[1..]
        .iter()
        .copied()
        .filter(|source| apps.contains(&app_name(source)))
        .collect();
    if named.is_empty() {
        return String::new();
    }
    let mut list: Vec<&str> = excluded.iter().map(String::as_str).collect();
    for source in &named {
        if !list.contains(source) {
            list.push(source);
        }
    }
    let it = if named.len() == 1 { "it" } else { "them" };
    format!(
        "; or leave {it} out with `bite config set index-exclude {}`",
        list.join(",")
    )
}

// ── detached crawl process management ──

fn crawl_binary() -> Result<std::path::PathBuf, BiteError> {
    let bin = bite_core::config::data_dir().join("bin").join("bite-crawl");
    if bin.exists() {
        return Ok(bin);
    }
    Err(BiteError::from(BridgeError::new(
        "index_unavailable",
        "bite-crawl binary not installed — run `bite install-helper --force`",
    )))
}

/// Absolute `kill` candidates, in preference order. The liveness probe and
/// the crawl-cancel signal must never resolve `kill` through PATH: a
/// plantable `kill` earlier on PATH would be executed instead — the same
/// gap the `ps` probes were hardened from (see `crawl_process_matches`).
const KILL_CANDIDATES: [&str; 2] = ["/bin/kill", "/usr/bin/kill"];

/// Run `kill` from the first candidate that actually executes.
/// Testable core of the probe/cancel paths — pass explicit candidates.
/// Returns `Some(status)` when a kill binary ran, `None` when no candidate
/// could be exec'd at all (callers must treat that as UNKNOWN, never as
/// success or failure).
fn run_kill_from(candidates: &[&str], args: &[&str]) -> Option<std::process::ExitStatus> {
    for kill in candidates {
        match std::process::Command::new(kill)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            Ok(st) => return Some(st),
            Err(_) => continue, // try the next kill location
        }
    }
    None
}

fn run_kill(args: &[&str]) -> Option<std::process::ExitStatus> {
    run_kill_from(&KILL_CANDIDATES, args)
}

pub(crate) fn pid_alive(pid: i32) -> bool {
    // signal 0 = liveness probe, from an absolute path (never PATH).
    // If NO kill binary could be executed at all, fail SAFE and report
    // alive: mapping "no probe ran" onto "dead" would make
    // `live_crawler_pid()` delete a live crawler's pidfile and double-spawn
    // a second crawl against Mail (mirrors the ps probes' fail-safe).
    run_kill(&["-0", &pid.to_string()])
        .map(|s| s.success())
        .unwrap_or(true)
}

pub fn mail_rows_present() -> Option<usize> {
    with_index(|index| {
        index
            .count(Some("app = 'mail'"))
            .map_err(|e| BiteError::from(BridgeError::new("index_error", e.to_string())))
    })
    .ok()
}

/// The crawl state as the lazy path, the live-mail gate and the
/// not-ready answer read it: the file's content, `never_run` when there is
/// no file. `status` reads the file through `crawl_state_file` instead,
/// which tells no file from one that cannot be read.
fn crawl_state() -> Value {
    let path = bite_core::config::data_dir().join("crawl-state.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or(json!({ "state": "unknown" })),
        Err(_) => json!({ "state": "never_run" }),
    }
}

fn crawl_pid() -> Option<i32> {
    crawl_pid_text()?.parse().ok()
}

/// Raw pidfile text — the cache key for the TTL-cached liveness verdict
/// (a rewritten pidfile means a new worker and must invalidate the cache).
fn crawl_pid_text() -> Option<String> {
    let path = bite_core::config::data_dir().join("crawl.pid");
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

/// Does this pid actually belong to a bite-crawl process? Pids get recycled;
/// kill(2)-alive alone would let us "cancel" (or be deadlocked by) some
/// unrelated process that inherited the number. A zombie is not a live
/// crawler either: until its parent reaps it, it still answers `kill -0`
/// and still shows its name, long after it finished, and every spawner
/// that keeps running (a daemon, an MCP server) would wait on it for good.
fn crawl_process_matches(pid: i32) -> bool {
    // absolute paths: PATH may be unset/odd inside service contexts
    for ps in ["/bin/ps", "/usr/bin/ps"] {
        match std::process::Command::new(ps)
            .args(["-o", "stat=", "-o", "comm=", "-p", &pid.to_string()])
            .output()
        {
            Ok(o) => return live_crawl_process(&String::from_utf8_lossy(&o.stdout)),
            Err(_) => continue, // try the next ps location
        }
    }
    // every exec failed — fail SAFE: assume the crawler is alive and keep
    // the pidfile. Treating a live crawler as dead here would delete its
    // pidfile and double-spawn two crawls against Mail.
    true
}

/// Is this `ps -o stat= -o comm=` line a live crawl worker? The state
/// comes first (`S`, `R`, `Z`…), then the executable's path. A process
/// in state `Z` has exited and only waits to be reaped.
fn live_crawl_process(ps_line: &str) -> bool {
    let mut columns = ps_line.trim().splitn(2, char::is_whitespace);
    let state = columns.next().unwrap_or("");
    let comm = columns.next().unwrap_or("");
    !state.starts_with('Z') && comm.to_lowercase().contains("bite-crawl")
}

/// How long after the pidfile was written a pid that is alive but does
/// not (yet) show the worker's name is taken for a crawl still starting.
pub(crate) const CRAWL_STARTING_MS: u64 = 2_000;

/// Pid from the pidfile only while a live bite-crawl owns it. Stale or
/// recycled entries are removed so they can neither block spawns (permanent
/// already_running) nor get signalled. UNCACHED — this is the fresh probe;
/// spawn/cancel paths depend on that.
///
/// A pid that is alive but shows another name is a crawl only just
/// started: until its exec completes it still shows the spawner's name.
/// Deleting the pidfile then (a daemon's tick, a status call, a gate, any
/// of them lands here microseconds after a spawn) leaves a live crawl that
/// nobody can see, and the next spawner starts another beside it. So the
/// pidfile is kept for a moment after it was written.
fn live_crawler_pid() -> Option<i32> {
    let pid = crawl_pid()?;
    let pidfile = bite_core::config::data_dir().join("crawl.pid");
    let written_at_ms = std::fs::metadata(&pidfile)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|written| {
            written
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .ok()
                .map(|since| since.as_millis() as u64)
        });
    let pidfile_fresh = pidfile_is_starting(written_at_ms, now_ms(), CRAWL_STARTING_MS);
    if pid_alive(pid) && (crawl_process_matches(pid) || crawl_is_starting(pid, pidfile_fresh)) {
        return Some(pid);
    }
    let _ = std::fs::remove_file(&pidfile);
    None
}

/// Is the pid a crawl still starting? A pidfile written moments ago says
/// so, and so does a parent that is a bite process (the daemon, an MCP
/// server, the CLI): until a new crawl's exec completes it still shows
/// the spawner's name, and on a loaded machine that can take longer than
/// any fixed window. When no probe could run the answer is no: the fresh
/// pidfile alone decides then.
fn crawl_is_starting(pid: i32, pidfile_fresh: bool) -> bool {
    pidfile_fresh || parent_is_bite(pid).unwrap_or(false)
}

/// Is the process that started `pid` a bite process?
fn parent_is_bite(pid: i32) -> Option<bool> {
    for ps in ["/bin/ps", "/usr/bin/ps"] {
        let read = |column: &str, pid: i32| {
            std::process::Command::new(ps)
                .args(["-o", column, "-p", &pid.to_string()])
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let Some(parent) = read("ppid=", pid).and_then(|text| text.trim().parse::<i32>().ok())
        else {
            continue;
        };
        let Some(comm) = read("comm=", parent) else {
            continue;
        };
        return Some(crate::daemon::executable_is_bite(&comm));
    }
    None
}

/// Was the pidfile written inside the last `window_ms`? A missing or
/// unreadable stamp is not "just written".
pub(crate) fn pidfile_is_starting(written_at_ms: Option<u64>, now_ms: u64, window_ms: u64) -> bool {
    match written_at_ms {
        // A stamp ahead of now is the clock's doing, not a fresh write.
        Some(written) if written <= now_ms => now_ms - written < window_ms,
        _ => false,
    }
}

/// Pure gate for the cached liveness verdict: usable only while the pidfile
/// text still matches what the verdict was computed from AND the TTL has
/// not elapsed.
fn liveness_cache_usable(
    cached_key: &str,
    cached_at_ms: u64,
    key: &str,
    now_ms: u64,
    ttl_ms: u64,
) -> bool {
    cached_key == key && now_ms.saturating_sub(cached_at_ms) <= ttl_ms
}

/// Injectable core of `live_crawler_pid_cached`: consult `cache` for an
/// alive verdict for `key` still within `ttl_ms`; on cache miss or
/// staleness run `fresh_probe` and cache ONLY an alive (Some) verdict — a
/// dead (None) verdict must never be cached, so stale pidfiles keep
/// getting cleared (that is what re-opens the eager auto-respawn).
pub(crate) fn cached_alive_verdict(
    cache: &Mutex<Option<LivenessHit>>,
    key: &str,
    now_ms: u64,
    ttl_ms: u64,
    fresh_probe: &mut dyn FnMut() -> Option<i32>,
) -> Option<i32> {
    if let Some(hit) = cache.lock().unwrap().as_ref() {
        if liveness_cache_usable(&hit.key, hit.at_ms, key, now_ms, ttl_ms) {
            return Some(hit.pid);
        }
    }
    let pid = fresh_probe()?;
    *cache.lock().unwrap() = Some(LivenessHit {
        key: key.to_string(),
        pid,
        at_ms: now_ms,
    });
    Some(pid)
}

/// Read-only crawler liveness with a short TTL. Status rendering, the
/// live-mail gate and the FTS gates call this many times per tool call (and
/// across rapid successive calls), and each fresh probe is a kill + ps.
/// Only the ALIVE verdict is cached: a not-alive result always goes through
/// the fresh identity-checked probe, so stale pidfiles keep getting cleared
/// (that is what re-opens the eager auto-respawn). Safety-critical paths —
/// `spawn_crawl`'s already_running check, `bulk_spawn`'s busy check,
/// `index_crawl_cancel` — call the uncached `live_crawler_pid()` instead.
fn live_crawler_pid_cached() -> Option<i32> {
    let key = crawl_pid_text()?;
    cached_alive_verdict(
        &LIVENESS_CACHE,
        &key,
        now_ms(),
        CRAWLER_LIVENESS_TTL_MS,
        &mut || live_crawler_pid(),
    )
}

fn crawl_running_cached() -> bool {
    live_crawler_pid_cached().is_some()
}

pub(crate) fn crawl_running() -> bool {
    live_crawler_pid().is_some()
}

/// Spawn the detached crawler. Safe to call when one already runs (returns
/// already_running).
pub(crate) fn spawn_crawl(params: &Value) -> Result<Value, BiteError> {
    let bin = crawl_binary()?;
    // One spawner at a time, whatever process it is (the daemon, an MCP
    // server's lazy refresh, a CLI rebuild): looking and then starting is
    // not atomic across processes, and two spawners passing the look
    // together start two crawls against Mail.
    let Some(_spawn_lock) = take_spawn_lock()? else {
        return Ok(json!({ "already_running": true, "pid": crawl_pid() }));
    };
    if crawl_running() {
        return Ok(json!({ "already_running": true, "pid": crawl_pid() }));
    }
    // The `done` a finished rebuild left is about to be overwritten by this
    // crawl's `running`: save the reset it earned first. A spawn that is
    // not itself a global full rebuild also ends a reset that is STILL
    // pending (the rebuild's crawl died unsettled), since a delta crawl
    // finishing `done` later would otherwise reset lines never re-read.
    let global_full = full_rebuild_resets_skip_record(params);
    settle_skip_record_for_spawn(!global_full);
    // A global full rebuild ingests the leftover batches BEFORE its mark:
    // their skips then belong to the record the finished rebuild replaces,
    // not to the rebuild's own count. Any other spawn ingests them after
    // the worker started, as it always did. The report rides along when
    // that took any: a caller that accounts for what a tick indexed (the
    // daemon's heartbeat) has to see this ingest too, or it under-reports.
    let mut ingested = if global_full {
        ingest_pending().ok()
    } else {
        None
    };

    let mut cmd = std::process::Command::new(&bin);
    // A process group of its own: a crawl is detached by design, and must
    // outlive whatever started it. In the spawner's group it died with it
    // (a supervisor's restart, a crash, a Ctrl-C in a terminal), writing
    // `cancelled` for nobody's cancel or leaving `running` behind.
    cmd.process_group(0);
    if let Some(days) = params.get("window_days").and_then(|v| v.as_i64()) {
        cmd.args(["--window-days", &days.to_string()]);
    }
    if let Some(mailbox) = params.get("mailbox").and_then(|v| v.as_str()) {
        cmd.args(["--mailbox", mailbox]);
    }
    // Bodies stay out while `index rebuild --no-body` is remembered
    // (asm-zzzgf9): the daemon's tick and a server's lazy start pass `{}`,
    // and without the marker their next pass would read every body back.
    if worker_no_body(params, no_body_remembered(&bite_core::config::data_dir())) {
        cmd.arg("--no-body");
    }
    // full: bypass the since-last-completed delta window and replay the
    // entire 365-day schedule (the worker decides; forwarded verbatim)
    if params
        .get("full")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        cmd.arg("--full");
    }
    // The sources the person left out (dec-ksw310), read from the file at
    // every spawn: the daemon outlives a `bite config set`, and the
    // process's cached copy would keep the setting it started with. A
    // config.toml that cannot be read leaves all five out.
    if let Some(list) = skip_mirrors_arg(&bite_core::config::excluded_sources().sources) {
        cmd.args(["--skip-mirrors", &list]);
    }
    // A GLOBAL full crawl replays every line: the record is marked for a
    // reset once that crawl FINISHES (`SkipRecord::settled`), never at the
    // spawn. The mark's clock is taken before the spawn, so every Mail
    // watermark the crawl stamps is at or after it.
    let reset_since_ms = global_full.then(now_ms);
    let mut child = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| BridgeError::new("index_unavailable", format!("cannot spawn crawler: {e}")))?;
    let pid = child.id();
    // 0600 from the start, like the rest of the data dir's state
    if let Err(e) = bite_core::fsops::write_private(
        &bite_core::config::data_dir().join("crawl.pid"),
        pid.to_string().as_bytes(),
    ) {
        // A crawl nobody can see is worse than no crawl: the mail gate,
        // the bulk busy check and cancel all read the pidfile, and the
        // next spawner would start another beside this one. Take it back.
        let _ = child.kill();
        let _ = child.wait();
        return Err(BiteError::from(BridgeError::new(
            "index_error",
            format!("cannot record the crawl's pid, crawl stopped again: {e}"),
        )));
    }
    // The lines skipped so far are about to be re-emitted (and re-skipped if
    // still malformed): once this crawl finishes the record restarts with
    // them instead of double-counting. Until then they stay: a cancelled or
    // crashed rebuild leaves them still missing.
    if let Some(since_ms) = reset_since_ms {
        mark_skip_reset_pending(since_ms, false);
    }
    let mut started = json!({
        "started": true,
        "pid": pid,
        "window_days": params.get("window_days").and_then(|v| v.as_i64()).unwrap_or(30),
        "note": "crawler is running detached; poll index_status — batches are ingested as they land"
    });
    if !global_full {
        ingested = ingest_pending().ok();
    }
    if let Some(report) = ingested {
        if report["batches_ingested"]
            .as_u64()
            .is_some_and(|batches| batches > 0)
        {
            started["ingested"] = report;
        }
    }
    Ok(started)
}

/// The marker in the data dir that remembers `bite index rebuild --no-body`
/// (asm-zzzgf9): while it is there every crawl is started with `--no-body`,
/// whoever starts it, and every ingest writes Mail records without their
/// body, whatever staged them (`ingest_options`). A rebuild with `no_body:
/// true` writes it; only an explicit request for bodies removes it (`no_body:
/// false`, CLI `--with-body`), and `index wipe` leaves it: it is a setting,
/// not index data.
pub(crate) const NO_BODY_MARKER: &str = "mail-no-body";

/// How staged batches are ingested: while the no-body marker is there, Mail
/// records go in without their body. Read at every ingest, so a crawl that
/// was already running when bodies were turned off, or a batch staged
/// before, stores none either: the one guarantee, whatever produced them.
fn ingest_options() -> bite_index::IngestOptions {
    bite_index::IngestOptions {
        mail_without_content: no_body_remembered(&bite_core::config::data_dir()),
    }
}

/// The body choice an explicit rebuild makes: `Some(true)` for `no_body:
/// true` (remember it), `Some(false)` for `no_body: false` (forget it), and
/// None for a rebuild that does not say, or says something that is not a
/// boolean: the choice is left as it is.
fn body_choice(params: &Value) -> Option<bool> {
    params.get("no_body").and_then(Value::as_bool)
}

/// Is `index rebuild --no-body` remembered in `data`? Anything at the
/// marker's name counts, a link or a file that cannot be read included:
/// the doubt goes to leaving bodies out.
pub(crate) fn no_body_remembered(data: &std::path::Path) -> bool {
    std::fs::symlink_metadata(data.join(NO_BODY_MARKER)).is_ok()
}

/// Remember (`no_body` true) or forget the choice of an explicit rebuild.
/// A marker that cannot be written, or removed, fails the rebuild: going on
/// would store what the person just said not to, or keep leaving out what
/// they just asked back.
fn remember_no_body(data: &std::path::Path, no_body: bool) -> Result<(), BiteError> {
    let path = data.join(NO_BODY_MARKER);
    let failed = |what: &str, e: std::io::Error| {
        BiteError::from(BridgeError::new(
            "index_error",
            format!("cannot {what} the no-body marker {}: {e}", path.display()),
        ))
    };
    if no_body {
        bite_core::fsops::write_private(&path, format!("{{\"at_ms\":{}}}", now_ms()).as_bytes())
            .map_err(|e| failed("write", e))
    } else {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(failed("remove", e)),
        }
    }
}

/// Is the worker started with `--no-body`: asked for by this call, or
/// remembered from an earlier rebuild.
fn worker_no_body(params: &Value, remembered: bool) -> bool {
    remembered || wants_no_body(params)
}

fn wants_no_body(params: &Value) -> bool {
    params
        .get("no_body")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// The Mail disk pass's own files in the data dir (MailDiskCrawl.swift's
/// `snapshotName` and `suspiciousName`): what the last pass knew of each
/// message and the count of passes stopped on a suspicious removal.
pub(crate) const MAIL_DISK_SNAPSHOT: &str = "mail-disk-snapshot.bin";
pub(crate) const MAIL_DISK_SUSPICIOUS: &str = "mail-disk-suspicious";

/// Remove the disk pass's snapshot, its sidecar and any snapshot left half
/// written (`<name>.<unique>.tmp`) from `data`. The next pass then has no
/// snapshot and re-stages every live row of the horizon.
fn remove_mail_disk_snapshot(data: &std::path::Path) {
    let _ = std::fs::remove_file(data.join(MAIL_DISK_SNAPSHOT));
    let _ = std::fs::remove_file(data.join(MAIL_DISK_SUSPICIOUS));
    let Ok(entries) = std::fs::read_dir(data) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let leftover = [MAIL_DISK_SNAPSHOT, MAIL_DISK_SUSPICIOUS]
            .iter()
            .any(|base| name.starts_with(&format!("{base}.")) && name.ends_with(".tmp"));
        if leftover {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The value of the worker's `--skip-mirrors`: the sources left out (as
/// `excluded_sources` reads them), comma-joined in the order the config
/// lists them, or None when none is (the flag is then not passed at all).
fn skip_mirrors_arg(sources: &[String]) -> Option<String> {
    (!sources.is_empty()).then(|| sources.join(","))
}

/// Hold `<data dir>/.spawn.lock` for as long as one spawn is under way.
/// `None` when another spawner holds it: that one is starting the crawl.
/// Only a plain file is locked and the open refuses to follow a symlink,
/// as for the daemon's own lock; and only "would block" means another
/// spawner, since anything else (a filesystem without flock) is a failure
/// to lock, and saying a crawl is starting when none is would hold every
/// spawn back for good.
fn take_spawn_lock() -> Result<Option<std::fs::File>, BiteError> {
    use std::os::unix::fs::OpenOptionsExt;

    let path = bite_core::config::data_dir().join(".spawn.lock");
    let lock_error = |what: &str, e: std::io::Error| {
        BiteError::from(BridgeError::new(
            "index_error",
            format!("cannot {what} the spawn lock {}: {e}", path.display()),
        ))
    };
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if !meta.file_type().is_file() || meta.file_type().is_symlink() {
            return Err(BiteError::from(BridgeError::new(
                "index_error",
                format!(
                    "{} is not a plain file, so it cannot be the spawn lock",
                    path.display()
                ),
            )));
        }
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| lock_error("open", e))?;
    match fs2::FileExt::try_lock_exclusive(&lock) {
        Ok(()) => Ok(Some(lock)),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(lock_error("lock", e)),
    }
}

/// Pure gate: a rebuild resets the durable skipped-line record only when it
/// replays EVERYTHING. A `--mailbox` rebuild re-emits one mailbox's lines,
/// so the skips recorded for the other mailboxes must survive it — those
/// records are still missing.
fn full_rebuild_resets_skip_record(params: &Value) -> bool {
    let full = params
        .get("full")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let no_mailbox_filter = params
        .get("mailbox")
        .and_then(|v| v.as_str())
        .is_none_or(str::is_empty);
    full && no_mailbox_filter
}

// ── index-backed search (fast path) ──

/// Upper bound for client-supplied search limits. Each hit embeds a content
/// snippet, so the limit trades response size against latency; 200 keeps a
/// single MCP response well inside frame limits no matter what the client asks.
pub const MAX_SEARCH_LIMIT: u64 = 200;
const DEFAULT_SEARCH_LIMIT: u64 = 20;

fn search_limit(params: &Value) -> usize {
    params
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT) as usize
}

fn search_params_to_query(params: &Value) -> bite_index::SearchQuery {
    let g = |k: &str| params.get(k).and_then(|v| v.as_str()).map(String::from);
    bite_index::SearchQuery {
        text: g("query"),
        app: g("app"),
        container: g("mailbox").or_else(|| g("container")),
        // the MCP param is `unread` (true → unread messages) while the index
        // stores `read`; inverting here was returning READ mail for
        // unread:true — opposite of the live path
        read: params
            .get("unread")
            .and_then(|v| v.as_bool())
            .map(|unread| !unread),
        flagged: params.get("flagged").and_then(|v| v.as_bool()),
        junk: params.get("junk").and_then(|v| v.as_bool()),
        completed: params.get("completed").and_then(|v| v.as_bool()),
        since_ms: params
            .get("since")
            .and_then(|v| v.as_str())
            .and_then(bite_core::dates::parse_to_epoch_ms),
        until_ms: params
            .get("until")
            .and_then(|v| v.as_str())
            .and_then(bite_core::dates::parse_to_epoch_ms),
        limit: search_limit(params),
        participant_contains: None,
        title_contains: g("subject"),
        content_contains: g("body"),
        account: g("account"),
        // `skip_count` opts a filter-only search out of the exact-total
        // COUNT scan (a second full filtered pass) — `count`/`total` comes
        // back null, mirroring what full-text queries already return.
        skip_exact_count: params
            .get("skip_count")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

/// Mail search served from the entity index (fast path). Returns None when
/// the caller should fall back to the live Apple Events path (index has no
/// Mail rows at all — never crawled). When the index exists but a crawl is
/// still filling it, serves from the index and/or degrades to a SHORT live
/// attempt with instant "indexing in progress" feedback instead of hanging.
pub fn try_mail_search(params: &Value) -> Option<Result<Value, BiteError>> {
    let mail_rows = mail_rows_present()?;
    if mail_rows == 0 {
        // never crawled: kick the crawler once (cooldown-guarded), then let
        // the caller decide — MCP falls back to live with a short budget.
        auto_refresh_if_stale();
        return None;
    }
    let mut q = search_params_to_query(params);
    q.app = Some("mail".into());
    q.text = params
        .get("query")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| q.text.clone());
    // The index's `participants` gains to-recipient addresses as rows are
    // re-crawled, but rows indexed before that change still carry the
    // sender only — serving `to` from the index would silently miss them.
    // Fall back to the live path (which checks toRecipients) until a full
    // reindex (`index_rebuild full: true`) has backfilled recipients.
    if params.get("to").and_then(|v| v.as_str()).is_some() {
        return None;
    }
    // `from` filters on the sender, which IS what the index stores.
    if let Some(from) = params.get("from").and_then(|v| v.as_str()) {
        q.participant_contains = Some(from.to_string());
    }
    Some(with_index(|index| {
        let res = index
            .search(&q)
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        Ok(json!({
            "messages": res.hits,
            "source": "index",
            "count": res.total,
            "truncated": res.total.map(|t| t > res.hits.len()).unwrap_or(false),
            "scanned": res.hits.len(),
            "note": index_search_note(res.total, q.skip_exact_count),
        }))
    }))
}

/// The note must not promise an exact count that isn't there: `total` is
/// `None` both for skipped count scans (`skip_count`) and for full-text
/// queries (page-only — an exact total would need a second full pass).
fn index_search_note(total: Option<usize>, skip_exact_count: bool) -> &'static str {
    match (total, skip_exact_count) {
        (Some(_), _) => "served from the entity index — exact count, no Apple Events",
        (None, true) => {
            "served from the entity index — count skipped (skip_count), no Apple Events"
        }
        (None, false) => "served from the entity index — page only (full-text), no Apple Events",
    }
}

/// Instant, non-blocking response for agents querying Mail while the index
/// is still being built and the live Apple Events path is slow/unavailable.
pub fn not_ready_response(why: &str) -> Value {
    let state = crawl_state();
    json!({
        "source": "not_ready",
        "messages": [],
        "indexing": {
            "state": state.get("state").and_then(|v| v.as_str()).unwrap_or("unknown"),
            "processed": state.get("processed").and_then(|v| v.as_i64()).unwrap_or(0),
            "found": state.get("found").and_then(|v| v.as_i64()).unwrap_or(0),
            "alive": crawl_running_cached(),
        },
        "why": why,
        "hint": "Mail indexing is still in progress. Searches may be slow or empty until it completes — poll index_status, or retry in a few minutes. You can still use mail_messages_get for a specific message id.",
    })
}

/// Unified cross-app search (local tool).
pub fn unified_search(params: &Value) -> Result<Value, BiteError> {
    let q = search_params_to_query(params);
    with_index(|index| {
        let res = index
            .search(&q)
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        Ok(json!({
            "hits": res.hits,
            "total": res.total,
            "note": "search covers whatever has been indexed — run index_rebuild to refresh"
        }))
    })
}

// ── local tools ──

/// Tools served locally by the control plane (no helper round-trip for the
/// query itself; mail_bulk_* and index_rebuild spawn the detached worker).
pub const LOCAL_TOOLS: &[&str] = &[
    "index_rebuild",
    "index_status",
    "index_crawl_cancel",
    "index_wipe",
    "index_forget",
    "search",
    "mail_bulk_mark",
    "mail_bulk_move",
    "mail_bulk_delete",
];

pub fn is_local_tool(name: &str) -> bool {
    LOCAL_TOOLS.contains(&name)
}

/// Live Mail tools that read Mail one Apple Event at a time — these are the
/// ones that hang while Mail is saturated or a crawl is hammering it.
pub const LIVE_MAIL_TOOLS: &[&str] = &[
    "mail_accounts",
    "mail_mailboxes_list",
    "mail_messages_search",
    "mail_message_get",
    "mail_reply",
    "mail_forward",
    "mail_move",
    "mail_mark",
    "mail_delete",
    "mail_attachment_save",
];

pub fn is_live_mail_tool(name: &str) -> bool {
    LIVE_MAIL_TOOLS.contains(&name)
}

/// Returns Some(deferred-response) when a live Mail call should get instant
/// feedback instead of blocking behind a slow/unready path. None → run live.
pub fn gate_live_mail(name: &str, params: &Value) -> Option<Value> {
    if !is_live_mail_tool(name) {
        return None;
    }
    if params
        .get("force_live")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return None; // caller accepts the slow live price
    }
    let rows = mail_rows_present().unwrap_or(0);
    if rows > 0 && !crawl_running_cached() {
        return None; // index ready, Mail calm — run live normally
    }
    let state = crawl_state();
    Some(json!({
        "deferred": true,
        "tool": name,
        "reason": if rows == 0 { "index_not_ready" } else { "indexing_in_progress" },
        "indexing": {
            "state": state.get("state").and_then(|v| v.as_str()).unwrap_or("unknown"),
            "processed": state.get("processed").and_then(|v| v.as_i64()).unwrap_or(0),
            "found": state.get("found").and_then(|v| v.as_i64()).unwrap_or(0),
        },
        "hint": "Mail indexing is still in progress — live Mail queries compete with it and may take minutes. Either retry soon (the index will serve this instantly), or re-call with force_live: true to accept a slow live query.",
    }))
}

/// Mail search fast path — returns Some(result) when served from the index
/// or when an instant not-ready response should be given; None means fall
/// back to the normal live helper call with the standard timeout.
pub fn try_search_local(params: &Value) -> Option<Result<Value, BiteError>> {
    auto_refresh_if_stale();
    try_mail_search(params)
}

/// Self-healing: if the index is stale/never built and no crawler runs,
/// respawn it — at most once per 15 minutes (cooldown), from any process,
/// unless the indexer is on duty (see `login_item::on_duty`): then the
/// daemon's ticks are the only thing that starts crawls. A `blocked` crawl
/// is probed again on the daemon's own cadence instead (see
/// `lazy_spawn_due`).
fn auto_refresh_if_stale() {
    // First, before the cooldown is spent: while the indexer is on duty
    // (registered as a login item, and its daemon alive or only just
    // registered), the daemon is the one that starts crawls, on its own
    // clock, and a server starting one beside it races the daemon for
    // Mail.
    if crate::login_item::agent_on_duty() {
        return;
    }
    // Read on every call, a few hundred bytes: whether the crawl is
    // blocked decides which cooldown applies.
    let state = crawl_state();
    let hours = bite_core::config::Config::cached()
        .auto_refresh_hours
        .unwrap_or(24);
    if lazy_spawn_due(
        &state,
        now_ms(),
        &LAZY,
        || crate::daemon::read_access_granted(&crate::daemon::access_granted_path()),
        crate::daemon::backoff_cap_ms(),
        hours,
        crawl_running_cached,
    ) {
        let _ = spawn_crawl(&json!({}));
    }
}

/// The lazy path's memory, per process.
struct LazyClocks {
    /// The last call that passed the 15-minute cooldown, for any crawl
    /// state but `blocked`.
    last_call_ms: AtomicU64,
    /// When this process last started a crawl for a `blocked` crawl state:
    /// the re-probe's own start, which the block's hold is counted from and
    /// which spends an access-granted stamp.
    last_probe_ms: AtomicU64,
}

/// The per-process cooldown of the lazy path, for any crawl state but
/// `blocked`.
const LAZY_COOLDOWN_MS: u64 = 15 * 60 * 1000;

/// Whether the lazy path starts a crawl now, given the crawl state it read,
/// and the clock it is stamped on when it does. The access-granted stamp
/// and whether a crawler runs are read only when the decision needs them.
///
/// A crawl left `blocked` waits for a person: it is probed again on the
/// daemon's own cadence for its reason (`daemon::blocked_hold_ms`, from the
/// block's last word and from this process's last re-probe), or at once
/// after a probe found access granted, and never on staleness, the failure
/// counter or the 15-minute cooldown, which a block neither spends nor
/// waits for. Any other state passes the cooldown first, spending it on the
/// call, not on a start: a server's read path asks on every call.
fn lazy_spawn_due(
    state: &Value,
    now_ms: u64,
    clocks: &LazyClocks,
    access_granted_ms: impl FnOnce() -> Option<u64>,
    failure_backoff_ms: u64,
    auto_refresh_hours: u64,
    crawl_running: impl FnOnce() -> bool,
) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let state_str = state
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("never_run");
    if state_str == "blocked" {
        let last_probe = match clocks.last_probe_ms.load(SeqCst) {
            0 => None,
            at => Some(at),
        };
        if !blocked_probe_due(
            state,
            last_probe,
            access_granted_ms(),
            now_ms,
            failure_backoff_ms,
        ) {
            return false;
        }
        clocks.last_probe_ms.store(now_ms, SeqCst);
        return true;
    }
    let last = clocks.last_call_ms.load(SeqCst);
    if now_ms.saturating_sub(last) < LAZY_COOLDOWN_MS {
        return false;
    }
    clocks.last_call_ms.store(now_ms, SeqCst);
    let failures = state.get("failures").and_then(|v| v.as_u64()).unwrap_or(0);
    // cached liveness: this is only the early stand-down check — the
    // authoritative already_running check inside spawn_crawl is always
    // fresh, so a stale "alive" can delay a respawn by the TTL at most and
    // can never double-spawn.
    if state_str == "running" && crawl_running() {
        return false;
    }
    let stale = state
        .get("updated_at")
        .and_then(|v| v.as_str())
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| {
            let t_ms = t.timestamp_millis() as u64;
            now_ms.saturating_sub(t_ms)
        })
        .unwrap_or(u64::MAX);
    // never_run → immediately useful; failed → retry (but a crash loop
    // backs off to 24 h staleness after 5 consecutive failures — the
    // cooldown is per-process and can't bound fresh CLIs);
    // cancelled is user intent — never eagerly respawned.
    respawn_eligible(state_str, stale, auto_refresh_hours, failures)
}

/// Whether the lazy path probes a `blocked` crawl state again now: the
/// daemon's own rule (`daemon::crawl_due_at`), read from the same file the
/// way a tick reads it, so a server with no indexer on duty never probes
/// inside a block's hold. `last_spawn_ms` is this process's last re-probe
/// of a blocked crawl (`LazyClocks::last_probe_ms`), never a mere call.
fn blocked_probe_due(
    state: &Value,
    last_spawn_ms: Option<u64>,
    access_granted_ms: Option<u64>,
    now_ms: u64,
    failure_backoff_ms: u64,
) -> bool {
    let seen = crate::daemon::seen_from_state(Some(state));
    let input = crate::daemon::TickInput {
        crawl_state: &seen.state,
        bulk_job: seen.bulk,
        crawler_alive: false,
        last_completed_ms: seen.last_completed_ms,
        backfill_pending: crate::daemon::backfill_pending(&seen),
        updated_at_ms: seen.updated_at_ms,
        now_ms,
        failures: seen.failures,
        failure_backoff_ms,
        staged: 0,
        last_spawn_ms,
        blocked_reason: seen.reason.as_deref(),
        access_granted_ms,
    };
    crate::daemon::decide(&input).spawn
}

/// Auto-refresh decision. `age_ms` is the crawl-state updated_at age,
/// `failures` the consecutive-failure counter persisted by the crawler
/// (additive contract — absent means 0).
fn respawn_eligible(state: &str, age_ms: u64, threshold_hours: u64, failures: u64) -> bool {
    state == "never_run"
        || (state == "failed" && failures < crate::daemon::MAX_EAGER_FAILURES)
        || stale_after_ms(age_ms, threshold_hours)
}

/// `updated_at` age in MILLISECONDS vs a refresh threshold in hours.
/// Keep the units explicit: an epoch-ms ÷ 3600 here once fired auto-refresh
/// ~86 s in instead of after 24 h.
fn stale_after_ms(age_ms: u64, threshold_hours: u64) -> bool {
    age_ms / 3_600_000 >= threshold_hours
}

// ── tool entry points ──

fn rebuild(params: &Value, handle: &BridgeHandle) -> Result<Value, BiteError> {
    // warm the helper so the TCC identity is established for future Mail ops
    let _ = handle.get()?;
    // An explicit choice sets bodies for every later pass (asm-zzzgf9):
    // `no_body: true` remembers it, `no_body: false` forgets it, and a
    // rebuild that does not say leaves it.
    let choice = body_choice(params);
    if let Some(no_body) = choice {
        remember_no_body(&bite_core::config::data_dir(), no_body)?;
    }
    // Bodies just turned off: a crawl already running reads them still, so
    // it is stopped (bounded) and this rebuild's pass starts in its place.
    // Ingest drops them while the marker holds whatever happens here.
    let stopped = if choice == Some(true) {
        live_crawler_pid().map(|pid| (pid, stop_crawl(pid)))
    } else {
        None
    };
    let mut started = spawn_crawl(params)?;
    if let Some((pid, outcome)) = stopped {
        started["stopped_crawl"] = json!({ "pid": pid, "stopped": outcome == CrawlStop::Stopped });
    }
    Ok(started)
}

/// What became of a crawl that was asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrawlStop {
    /// It exited within the wait.
    Stopped,
    /// The signal went out and it was still alive after the wait.
    Survived,
    /// No kill could be delivered (or none ran).
    NotSignalled,
}

/// Ask the crawl `pid` to stop (SIGTERM) and wait, bounded, for it to go:
/// the worker's handler takes up to ~2 s (cancel observed, a last flush, the
/// state written), so up to ~3 s. The pidfile is removed once it is gone.
fn stop_crawl(pid: i32) -> CrawlStop {
    // absolute-path kill (plantable-binary hardening). None (no binary ran)
    // maps to not signalled: the pidfile is never touched then.
    let ok = run_kill(&[&pid.to_string()])
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return CrawlStop::NotSignalled;
    }
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if live_crawler_pid() != Some(pid) {
            let _ = std::fs::remove_file(bite_core::config::data_dir().join("crawl.pid"));
            return CrawlStop::Stopped;
        }
    }
    CrawlStop::Survived
}

fn cancel(handle: Option<&BridgeHandle>) -> Result<Value, BiteError> {
    if let Some(h) = handle {
        let _ = h.get()?;
    }
    match live_crawler_pid() {
        // wait out the graceful cancel (`stop_crawl`): a 300 ms check
        // misreported normal exits as "process survived". A kill that could
        // not provably be delivered reports `cancelled: false` and never
        // touches the pidfile.
        Some(pid) => match stop_crawl(pid) {
            CrawlStop::Stopped => Ok(json!({ "cancelled": true, "pid": pid })),
            CrawlStop::Survived => Ok(json!({
                "cancelled": false,
                "pid": pid,
                "note": "process survived SIGTERM — inspect manually",
            })),
            CrawlStop::NotSignalled => Ok(json!({ "cancelled": false, "pid": pid })),
        },
        None => Ok(json!({ "cancelled": false, "note": "no running crawler" })),
    }
}

pub fn wipe(confirm: bool) -> Result<Value, BiteError> {
    if !confirm {
        return Ok(json!({
            "would_wipe": dir().display().to_string(),
            "confirm_required": true,
        }));
    }
    // No crawl may start while the files go (the spawn lock, when no other
    // spawner holds it), and one that runs is stopped first and waited for
    // (bounded): a worker still alive would write the crawl state, its
    // batches or the disk pass's snapshot back after they are removed.
    let _spawn_lock = take_spawn_lock().ok().flatten();
    let still_running = live_crawler_pid().and_then(|pid| match stop_crawl(pid) {
        CrawlStop::Stopped => None,
        CrawlStop::Survived | CrawlStop::NotSignalled => Some(pid),
    });
    let mut wiped = with_index(|index| {
        index
            .wipe()
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        let _ = std::fs::remove_dir_all(staging());
        // crawl-state.json too: it carries the delta watermark
        // (mail_completed_at). A wiped index must never look "already
        // crawled up to <recent>" to the next run — that would skip the
        // backfill entirely on a delta and leave the fresh index with a
        // single recent window. Stale crawl.pid is also gone so nothing
        // references the dead run.
        let _ = std::fs::remove_file(bite_core::config::data_dir().join("crawl-state.json"));
        // the gate's cached crawl-state verdict died with the file — serve
        // nothing until a fresh crawl records state again
        *CRAWL_STATE_CACHE.lock().unwrap() = None;
        let _ = std::fs::remove_file(bite_core::config::data_dir().join("crawl.pid"));
        // Purge-scope tombstones go too: wipe is the COMPLETE reset, and a
        // wiped-then-rebuilt index whose rows never come back (because an old
        // tombstone still skips them) would look exactly like a broken crawl.
        let _ = std::fs::remove_file(purge_scopes_path());
        // The durable idempotency ledger as well: it carries the subjects
        // and recipients of recent keyed sends (PRIVACY.md), and a wipe
        // that leaves send metadata behind is not a complete reset.
        let _ = std::fs::remove_file(
            bite_core::config::data_dir().join(crate::idempotency::LEDGER_FILE),
        );
        // The durable skipped-line record too: every batch is re-crawled
        // into the fresh index, so the old counts describe nothing that is
        // still missing.
        clear_skip_record();
        // The indexer's heartbeat too: it tells the next daemon when a
        // crawl was last started and `index status` what the last tick
        // did, and neither means anything over an index that is gone.
        let _ = std::fs::remove_file(crate::daemon::heartbeat_path());
        // The Mail disk pass's snapshot and its sidecar: the snapshot lists
        // every message the index knew (row ids, mailboxes, dates, account
        // names), and a clean slate leaves none of it (PRIVACY.md). The
        // no-body marker stays: it is a setting, not index data.
        remove_mail_disk_snapshot(&bite_core::config::data_dir());
        Ok(json!({ "wiped": true }))
    })?;
    if let Some(pid) = still_running {
        wiped["crawl_still_running"] = json!(pid);
        wiped["note"] = json!(
            "a crawl could not be stopped and may write its state or snapshot back: \
             run `bite index cancel`, then `bite index wipe --yes` again"
        );
    }
    Ok(wiped)
}

/// SQL filter for the scoped purge. Reuses the store's single-quote escape so
/// a container like `O'Brien` can never break out of the literal.
fn forget_filter(app: Option<&str>, container: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(a) = app {
        parts.push(format!("app = {}", bite_index::store::sql_str(a)));
    }
    if let Some(c) = container {
        parts.push(format!("container = {}", bite_index::store::sql_str(c)));
    }
    parts.join(" AND ")
}

/// The error a confirmed `index_forget` reports when its writer lock cannot
/// be taken. Busy is the one case retry advice is for; a lock-file I/O
/// failure (read-only index dir, wrong owner) is reported as what it is, or
/// the client would retry a write that is not in progress. A free fn (like
/// `finish_purge`) so both arms are pinned by tests without the
/// process-global index.
fn forget_lock_error(e: bite_index::LockError) -> BridgeError {
    match e {
        bite_index::LockError::Busy => BridgeError::new(
            "index_lock_error",
            "an index write is in progress — retry index_forget shortly",
        ),
        bite_index::LockError::Io(e) => BridgeError::new("index_error", e.to_string()),
    }
}

// ── purge-scope tombstones ──────────────────────────────────────────────────

/// Recorded `index_forget` scopes. Consulted at every ingest so rows inside
/// a purged scope are skipped instead of re-imported by the next full crawl.
fn purge_scopes_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join("purge-scopes.json")
}

/// Read the recorded scopes. Missing file = none recorded. A corrupt file is
/// treated as none recorded (with a loud stderr line) rather than wedging
/// every ingest — the store's purge already happened; only the skip-list is
/// degraded, and `index_forget` re-records it on the next purge.
fn read_purge_scopes(path: &std::path::Path) -> Vec<bite_index::PurgeScope> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|e| {
            eprintln!("bite: purge-scopes.json unreadable ({e}) — treating as no scopes recorded");
            Vec::new()
        }),
        Err(_) => Vec::new(),
    }
}

/// Append a scope to the tombstone set (deduped on app+container; re-forgetting
/// a scope never duplicates). 0600 via write_private: the file names
/// mailboxes/calendars the user deliberately purged — metadata worth keeping
/// private. `index_wipe` deletes the file (complete reset, tombstones too).
fn record_purge_scope(
    path: &std::path::Path,
    app: Option<&str>,
    container: Option<&str>,
) -> std::io::Result<()> {
    let mut scopes = read_purge_scopes(path);
    if scopes.iter().any(|s| s.same_scope(app, container)) {
        return Ok(());
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .ok();
    scopes.push(bite_index::PurgeScope {
        app: app.map(str::to_owned),
        container: container.map(str::to_owned),
        recorded_ms: now_ms,
    });
    let bytes = serde_json::to_vec_pretty(&scopes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bite_core::fsops::write_private(path, &bytes)
}

/// One physical-reclamation step of a confirmed `forget`, with the label
/// its failure is reported under. The lifetime lets steps borrow the
/// caller's index handle (or test locals) instead of requiring 'static.
struct ReclaimStep<'a> {
    name: &'static str,
    run: Box<dyn FnMut() -> Result<(), String> + 'a>,
}

/// The post-delete tail of a confirmed `index_forget`: record the purge
/// scope FIRST, then run each reclamation step best-effort, and always
/// return the purge result.
///
/// The ordering is load-bearing: the reclaim steps are slow table-wide
/// rewrites that can fail (disk full mid-rewrite), and a scope left
/// unrecorded by such a failure would be silently undone by the next
/// `full:true` rebuild — a worse outcome than bytes lingering on disk.
/// Reclamation is best-effort for the same reason: each step only shrinks
/// the on-disk footprint, never the logical purge (rows are already
/// masked in every query path), so a failure degrades to a
/// `reclaim_warning` instead of failing the call — a `?` failure here
/// would have the caller retry into a 0-row delete that hits the same
/// wall. Split out with injectable steps so tests pin the ordering and
/// the best-effort degradation without standing up the process-global
/// index.
fn finish_purge(
    scopes_path: &std::path::Path,
    app: Option<&str>,
    container: Option<&str>,
    deleted: usize,
    scope: Value,
    steps: &mut [ReclaimStep<'_>],
) -> Value {
    let purge_recorded = record_purge_scope(scopes_path, app, container).is_ok();
    let mut reclaim_failures: Vec<String> = Vec::new();
    for step in steps.iter_mut() {
        if let Err(e) = (step.run)() {
            reclaim_failures.push(format!("{}: {e}", step.name));
        }
    }
    let mut out = json!({
        "deleted": deleted,
        "scope": scope,
        "note": "local index only — Apple data untouched; the scope is recorded and future crawls skip it (index_wipe clears the record)",
    });
    if !purge_recorded {
        out["warning"] =
            json!("could not persist the purge scope — a full re-crawl will re-import these rows");
    }
    if !reclaim_failures.is_empty() {
        // The only real retry is another `index_forget` with the same
        // scope: it deletes 0 rows but still runs the reclaim steps
        // unconditionally. The crawl-settled optimize does NOT qualify —
        // it keeps lance's 10% deletion threshold, which leaves a sparse
        // purge soft-deleted indefinitely.
        out["reclaim_warning"] = json!(format!(
            "purged rows are masked from every query, but their bytes were not fully reclaimed ({}); re-run index_forget with the same scope (confirm:true) to retry the reclaim",
            reclaim_failures.join("; ")
        ));
    }
    out
}

/// Scoped purge of index rows (app and/or container) — the LOCAL copy only;
/// Apple data is never touched. Full reset stays on `index_wipe` (which also
/// clears the delta watermark): an unscoped forget is refused so a bare
/// `confirm:true` can't nuke the index without the wipe-shaped response.
///
/// The confirmed scope is RECORDED as a tombstone and every later ingest
/// skips matching rows, so the purge is durable: a delta crawl, a
/// `full:true` rebuild, the 365-day backfill and a wipe+re-crawl of a
/// DIFFERENT index all leave the scope out. `index_wipe` clears the
/// tombstone set too — it stays the one true complete reset.
pub fn forget(params: &Value) -> Result<Value, BiteError> {
    let app = scope_arg(params, "app");
    let container = scope_arg(params, "container");
    let confirm = params
        .get("confirm")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if app.is_none() && container.is_none() {
        return Ok(json!({
            "error": "index_forget requires a scope: pass app and/or container (exact names). For a complete reset use index_wipe (CLI: bite index wipe), which also clears the crawl watermark.",
        }));
    }
    let filter = forget_filter(app.as_deref(), container.as_deref());
    with_index(|index| {
        let scope = json!({ "app": app, "container": container });
        if !confirm {
            let n = index
                .count(Some(&filter))
                .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
            return Ok(json!({
                "would_delete": n,
                "scope": scope,
                "filter": filter,
                "confirm_required": true,
            }));
        }
        // Count first: delete_where reports nothing, and the caller deserves
        // to know how many rows actually left.
        //
        // Writer lock around delete + compaction: this is a WRITE, and the
        // process-wide INDEX mutex is not a write lock (once the lock-scope
        // change lands it only guards the lazy open). wipe/ingest serialize
        // on the store's cross-process `.writer.lock` — a purge must too, or
        // a concurrent auto-ingest (this or another process) can interleave
        // merge-inserts with the delete. Busy is an explicit error, not a
        // silent skip: user-initiated destructive call, deserves a retry.
        // The Busy / lock-file-I/O split lives in `forget_lock_error`.
        let _writer = index.lock_writer().map_err(forget_lock_error)?;
        let n = index
            .count(Some(&filter))
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        index
            .delete_where(&filter)
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?;
        // Post-delete tail — scope recorded FIRST, reclamation best-effort
        // — lives in `finish_purge` (split out so its ordering and
        // degradation are pinned by tests without the process-global
        // index).
        Ok(finish_purge(
            &purge_scopes_path(),
            app.as_deref(),
            container.as_deref(),
            n,
            scope,
            &mut [
                // Deleted rows leave dead FTS fragments that still hold
                // plaintext until compaction — and lance's default
                // compaction threshold (10% of a fragment deleted) would
                // leave a sparse purge soft-deleted in the data files
                // indefinitely. Reclaim at ANY ratio, now, instead of
                // waiting for the next crawl-settled optimize.
                ReclaimStep {
                    name: "compaction",
                    run: Box::new(|| index.compact_deletions().map_err(|e| e.to_string())),
                },
                ReclaimStep {
                    name: "fts refresh",
                    run: Box::new(|| index.refresh_fts().map_err(|e| e.to_string())),
                },
                // Compaction only writes NEW fragments: the pre-compaction
                // data files still hold the purged plaintext until the old
                // table versions referencing them are pruned, and lance's
                // default prune window is 7 days. Prune eagerly — under
                // the writer lock — so the reclaim completes before
                // index_forget returns (this also drops the FTS index
                // fragments the refresh just replaced).
                ReclaimStep {
                    name: "version prune",
                    run: Box::new(|| index.prune_versions().map_err(|e| e.to_string())),
                },
            ],
        ))
    })
}

/// The recorded scopes that STILL skip every row the lifted scope would
/// have imported. Ingest skips a row when ANY recorded scope `matches` it
/// and a `None` field matches everything (bite-index), while
/// `record_purge_scope` dedupes on exact identity only — so lifting
/// `{mail, Junk}` while `{mail}` (or `{container: Junk}`) stays recorded
/// re-imports nothing. An unforget that reports success without naming
/// them would promise rows that never return.
fn still_covered_by(
    scopes: &[bite_index::PurgeScope],
    app: Option<&str>,
    container: Option<&str>,
) -> Vec<Value> {
    scopes
        .iter()
        .filter(|s| !s.same_scope(app, container))
        .filter(|s| {
            (s.app.is_none() || s.app.as_deref() == app)
                && (s.container.is_none() || s.container.as_deref() == container)
        })
        .filter_map(|s| serde_json::to_value(s).ok())
        .collect()
}

/// The recorded scopes that skip SOME of the lifted scope's rows without
/// covering all of them: a narrower tombstone (`{mail, Junk}` beside a
/// lifted `{container: Junk}`) still matches the rows it names, so an
/// unforget that reported only full covers would promise rows back that
/// stay out. Compatible on each field — either side is `None`, or both
/// are equal — and not a full cover (`still_covered_by`).
fn still_partly_covered_by(
    scopes: &[bite_index::PurgeScope],
    app: Option<&str>,
    container: Option<&str>,
) -> Vec<Value> {
    scopes
        .iter()
        .filter(|s| !s.same_scope(app, container))
        .filter(|s| {
            (s.app.is_none() || app.is_none() || s.app.as_deref() == app)
                && (s.container.is_none()
                    || container.is_none()
                    || s.container.as_deref() == container)
        })
        .filter(|s| {
            !((s.app.is_none() || s.app.as_deref() == app)
                && (s.container.is_none() || s.container.as_deref() == container))
        })
        .filter_map(|s| serde_json::to_value(s).ok())
        .collect()
}

/// Preview of a confirmed-`unforget` scope: how many recorded tombstones
/// (0 or 1 — `record_purge_scope` dedupes on the same identity) the exact
/// app+container names, plus the recorded list when the answer is none, so
/// the caller can see which scopes ARE recorded instead of guessing. A hit
/// whose rows a wider recorded scope still skips carries `still_covered_by`;
/// a narrower one that still skips some of its rows is named in
/// `still_partly_covered_by`.
fn unforget_preview(path: &std::path::Path, app: Option<&str>, container: Option<&str>) -> Value {
    let recorded = read_purge_scopes(path);
    let matches = recorded
        .iter()
        .filter(|s| s.same_scope(app, container))
        .count();
    let mut out = json!({
        "would_unforget": matches,
        "scope": { "app": app, "container": container },
        "confirm_required": true,
    });
    if matches == 0 {
        out["recorded"] = json!(recorded);
    } else {
        let covering = still_covered_by(&recorded, app, container);
        if !covering.is_empty() {
            out["still_covered_by"] = json!(covering);
        }
        let partial = still_partly_covered_by(&recorded, app, container);
        if !partial.is_empty() {
            out["still_partly_covered_by"] = json!(partial);
        }
    }
    out
}

/// Remove the tombstone whose app+container match EXACTLY from the recorded
/// set: the remaining entries are rewritten 0600, or the file is deleted
/// when the last one goes (the fresh-install shape — no file = no scopes).
/// Returns how many entries were removed (0 or 1) and the set as it stands
/// after the call. A call that matches nothing writes nothing.
fn unforget_scope(
    path: &std::path::Path,
    app: Option<&str>,
    container: Option<&str>,
) -> std::io::Result<(usize, Vec<bite_index::PurgeScope>)> {
    let mut scopes = read_purge_scopes(path);
    let before = scopes.len();
    scopes.retain(|s| !s.same_scope(app, container));
    let removed = before - scopes.len();
    if removed == 0 {
        return Ok((0, scopes));
    }
    if scopes.is_empty() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    } else {
        let bytes = serde_json::to_vec_pretty(&scopes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        bite_core::fsops::write_private(path, &bytes)?;
    }
    Ok((removed, scopes))
}

/// One scope argument of `index_forget` / `unforget` (`app` or `container`).
/// Empty strings count as absent: a JSON `"app": ""` must be refused like a
/// missing one, not become a filter matching nothing-but-still-scanned.
fn scope_arg(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// CLI-only undo of ONE recorded purge scope (`bite index unforget --app
/// <name> [--container <name>]`; without `confirm` it only previews).
///
/// The arguments must match a recorded scope exactly — the identity
/// `record_purge_scope` dedupes on — so lifting one scope can never widen
/// into a neighbour: an app-wide request does not touch `{mail, Junk}`, and
/// a miss removes nothing and reports what IS recorded. Afterwards the scope
/// is no longer skipped at ingest — unless a wider recorded scope still
/// covers it (`{mail}` or `{container: Junk}` beside `{mail, Junk}`; the
/// output then names them in `still_covered_by` and the rows stay skipped
/// until those are lifted too) or a narrower one still skips the rows it
/// names (`{mail, Junk}` beside a lifted `{container: Junk}`; named in
/// `still_partly_covered_by` — only those rows stay out) — but rows
/// already crawled do not return
/// by themselves (the delta watermark has moved past them): the next
/// `full: true` crawl imports them — `bite index rebuild --full`, or
/// `bite index rebuild --full --mailbox <name>` when the lifted scope is
/// one mailbox (a filtered crawl keeps the global mail watermark, so the
/// other mailboxes' next delta crawl is unaffected).
///
/// CLI-only on purpose: an MCP client must not be able to re-include one
/// mailbox the user deliberately purged. The complete reset stays on the
/// confirm-gated `index_wipe`, which is MCP-callable and drops every
/// purge record along with the whole index.
pub fn unforget(params: &Value) -> Result<Value, BiteError> {
    let app = scope_arg(params, "app");
    let container = scope_arg(params, "container");
    let confirm = params
        .get("confirm")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if app.is_none() && container.is_none() {
        return Ok(json!({
            "error": "unforget requires a scope: pass app and/or container naming a recorded purge scope exactly (bite index status lists them). For a complete reset use index_wipe (CLI: bite index wipe).",
        }));
    }
    let path = purge_scopes_path();
    if !confirm {
        return Ok(unforget_preview(
            &path,
            app.as_deref(),
            container.as_deref(),
        ));
    }
    // Writer lock across the read-modify-write, the same lock a confirmed
    // `index_forget` records its tombstone under: an un-forget racing a
    // purge then either goes first (the purge re-reads the file and keeps
    // its own entry) or second (it sees the new entry). An unlocked rewrite
    // could drop a tombstone the user has just confirmed, silently ending
    // that purge's durability. Busy is an explicit retry error, as for the
    // purge.
    with_index(|index| {
        // Busy is the one case retry advice is for; a lock-file I/O failure
        // (read-only index dir, wrong owner) is reported as what it is, or
        // the client would retry an un-forget that is not in progress.
        let _writer = index.lock_writer().map_err(|e| match e {
            bite_index::LockError::Busy => BridgeError::new(
                "index_lock_error",
                "an index write is in progress — retry bite index unforget shortly",
            ),
            bite_index::LockError::Io(e) => BridgeError::new("index_error", e.to_string()),
        })?;
        Ok(finish_unforget(&path, app.as_deref(), container.as_deref())
            .map_err(|e| BridgeError::new("index_error", e.to_string()))?)
    })
}

/// The confirmed-`unforget` output: lift the exact identity, then name
/// the recorded scopes that still keep some of its rows out. Split out
/// with the tombstone path as its only state — the same shape as
/// `finish_purge` — so tests pin which keys the confirmed JSON carries and
/// which note it picks without the process-global index the writer lock
/// needs.
fn finish_unforget(
    path: &std::path::Path,
    app: Option<&str>,
    container: Option<&str>,
) -> std::io::Result<Value> {
    let (removed, remaining) = unforget_scope(path, app, container)?;
    let mut out = json!({
        "unforgotten": removed,
        "scope": { "app": app, "container": container },
    });
    if removed == 0 {
        out["recorded"] = json!(remaining);
        out["note"] = json!(
            "no recorded purge scope matches exactly — nothing changed (bite index status lists the recorded scopes)"
        );
        return Ok(out);
    }
    // Lifted, but only the exact identity: ingest skips a row when any
    // recorded scope matches it, so a wider tombstone that stays ({mail}
    // beside {mail, Junk}) keeps its rows out, and a narrower one
    // ({mail, Junk} beside a lifted {container: Junk}) keeps out the rows
    // it names.
    let covering = still_covered_by(&remaining, app, container);
    let partial = still_partly_covered_by(&remaining, app, container);
    if !partial.is_empty() {
        out["still_partly_covered_by"] = json!(partial);
    }
    if !covering.is_empty() {
        out["still_covered_by"] = json!(covering);
        out["note"] = json!(
            "this scope's own record is lifted, but the scopes in still_covered_by still skip its rows at ingest — they stay out until those are lifted too (bite index unforget, one scope at a time; bite index wipe for a clean slate)"
        );
    } else if !partial.is_empty() {
        out["note"] = json!(
            "this scope's own record is lifted and nothing covers all of it, but the scopes in still_partly_covered_by still skip the rows they name — those stay out until they are lifted too (bite index unforget, one scope at a time); the rest return with the next full crawl (bite index rebuild --full)"
        );
    } else {
        out["note"] = json!(
            "the scope is no longer skipped at ingest; its rows return with the next full crawl (bite index rebuild --full)"
        );
    }
    Ok(out)
}

/// Execute a local index tool. Returns None when `name` is not local.
pub fn run_local(
    name: &str,
    params: &Value,
    handle: Option<&BridgeHandle>,
) -> Option<Result<Value, BiteError>> {
    match name {
        "index_status" => {
            let crawl = handle.and_then(|h| {
                h.get()
                    .ok()
                    .and_then(|b| b.call("index.crawl_status", &json!({})).ok())
            });
            let mut base = match status() {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            if let Some(c) = crawl {
                base["crawl_helper"] = c;
            }
            Some(Ok(base))
        }
        "index_rebuild" => match handle {
            Some(h) => Some(rebuild(params, h)),
            None => Some(Err(cli_error("helper handle required"))),
        },
        "index_crawl_cancel" => Some(cancel(handle)),
        "index_wipe" => Some(wipe(
            params
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        )),
        "index_forget" => Some(forget(params)),
        "search" => Some(unified_search(params)),
        "mail_bulk_mark" | "mail_bulk_move" | "mail_bulk_delete" => Some(bulk_spawn(name, params)),
        _ => None,
    }
}

/// Like run_local but for known-local tools (unwraps the Option).
pub fn run_local_unwrapped(
    name: &str,
    params: &Value,
    handle: Option<&BridgeHandle>,
) -> Result<Value, BiteError> {
    match run_local(name, params, handle) {
        Some(r) => r,
        None => Err(cli_error(format!("'{name}' is not a local tool"))),
    }
}

/// Note on a spawned bulk job. Points at the REAL status tool: agents poll
/// `index_status` (there is no `job_status` tool — the old note sent them
/// polling a name that does not exist).
const BULK_JOB_NOTE: &str =
    "running detached — poll index_status; Mail does the iteration internally";

/// bulk tools run in the detached crawler process (its AE path is the only
/// fast one); mark/move/delete map to bite-crawl --bulk arguments.
fn bulk_spawn(name: &str, params: &Value) -> Result<Value, BiteError> {
    let op = match name {
        "mail_bulk_mark" => "mark",
        "mail_bulk_move" => "move",
        "mail_bulk_delete" => "delete",
        _ => return Err(cli_error("unknown bulk op")),
    };
    let mailbox = params
        .get("mailbox")
        .and_then(|v| v.as_str())
        .unwrap_or("INBOX")
        .to_string();
    let confirm = params
        .get("confirm")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let to_mailbox = params
        .get("to_mailbox")
        .and_then(|v| v.as_str())
        .map(String::from);
    let unread = params.get("unread").and_then(|v| v.as_bool());
    let read = params.get("read").and_then(|v| v.as_bool());
    let flagged = params.get("flagged").and_then(|v| v.as_bool());
    let junk = params.get("junk").and_then(|v| v.as_bool());
    let older = params.get("older_than_days").and_then(|v| v.as_i64());
    if let Some(d) = older {
        if d <= 0 {
            return Err(BiteError::from(BridgeError::new(
                "invalid_params",
                "older_than_days must be a positive integer",
            )));
        }
    }
    if op == "mark" && read.is_none() && flagged.is_none() && junk.is_none() {
        return Err(BiteError::from(BridgeError::new(
            "invalid_params",
            "bulk mark needs at least one of read/flagged/junk to set",
        )));
    }

    let selection_label = {
        let mut parts: Vec<String> = Vec::new();
        if let Some(u) = unread {
            parts.push(if u { "unread".into() } else { "read".into() });
        }
        if let Some(d) = older {
            parts.push(format!("older than {d} days"));
        }
        if op == "mark" {
            if let Some(v) = read {
                parts.push(format!("set read={v}"));
            }
            if let Some(f) = flagged {
                parts.push(format!("set flagged={f}"));
            }
            if let Some(j) = junk {
                parts.push(format!("set junk={j}"));
            }
        }
        if parts.is_empty() {
            "all messages".to_string()
        } else {
            parts.join(", ")
        }
    };

    if !confirm {
        return Ok(json!({
            "operation": op,
            "mailbox": mailbox,
            "selection": selection_label,
            "to_mailbox": to_mailbox,
            "confirm_required": true,
            "note": "review this preview, then re-call with confirm: true to execute",
        }));
    }

    let bin = crawl_binary()?;
    // The spawners' lock, as for a crawl: a bulk job and a crawl started
    // together would each write the pidfile over the other's, and one
    // worker would be invisible to cancel, to the busy check and to the
    // daemon.
    let Some(_spawn_lock) = take_spawn_lock()? else {
        return Err(BiteError::from(BridgeError::new(
            "already_running",
            "another crawl/bulk job is running — cancel it first or wait",
        )));
    };
    if crawl_running() {
        return Err(BiteError::from(BridgeError::new(
            "already_running",
            "another crawl/bulk job is running — cancel it first or wait",
        )));
    }
    // This job's `running` overwrites the `done` a finished rebuild left:
    // save the reset it earned first. A bulk job re-crawls nothing, so it
    // never ends a reset that is still pending.
    settle_skip_record_for_spawn(false);

    let mut cmd = std::process::Command::new(&bin);
    cmd.process_group(0);
    cmd.args(["--bulk-op", op, "--bulk-mailbox", &mailbox]);
    if let Some(to) = to_mailbox {
        cmd.args(["--to-mailbox", to.as_str()]);
    }
    if let Some(account) = params.get("account").and_then(|v| v.as_str()) {
        cmd.args(["--bulk-account", account]);
    }
    // `unread` is a SELECTION filter in both directions: true → unread
    // messages, false → already-read messages (an explicit false must not
    // silently widen to "all messages"). It never derives a setter.
    if let Some(u) = unread {
        cmd.args(["--unread", if u { "true" } else { "false" }]);
    }
    if let Some(d) = older {
        cmd.args(["--older-than-days", &d.to_string()]);
    }
    if op == "mark" {
        // forward the setters verbatim from the documented params — these
        // were parsed into the preview label only before, so bulk-mark
        // silently no-op'd
        if let Some(v) = read {
            let s = v.to_string();
            cmd.args(["--set-read", s.as_str()]);
        }
        if let Some(f) = flagged {
            let s = f.to_string();
            cmd.args(["--set-flagged", s.as_str()]);
        }
        if let Some(j) = junk {
            let s = j.to_string();
            cmd.args(["--set-junk", s.as_str()]);
        }
    }
    let mut child = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| BridgeError::new("index_error", format!("cannot spawn bulk worker: {e}")))?;
    let pid = child.id();
    // 0600 from the start, like the rest of the data dir's state
    if let Err(e) = bite_core::fsops::write_private(
        &bite_core::config::data_dir().join("crawl.pid"),
        pid.to_string().as_bytes(),
    ) {
        // A worker nobody can see is worse than none: take it back.
        let _ = child.kill();
        let _ = child.wait();
        return Err(BiteError::from(BridgeError::new(
            "index_error",
            format!("cannot record the bulk job's pid, job stopped again: {e}"),
        )));
    }
    Ok(json!({
        "started": true,
        "job": name,
        "pid": pid,
        "mailbox": mailbox,
        "selection": selection_label,
        "note": BULK_JOB_NOTE
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_index_mutex_guards_only_the_open() {
        // Tripwire pinning the concurrency shape of `with_index`: the
        // process-wide INDEX mutex must be taken in EXACTLY ONE place
        // (`shared_index`, which only opens-or-clones and returns), so the
        // opportunistic ingest + FTS refresh + the caller's query all run
        // OUTSIDE the global lock. Reintroducing a `.lock()` into
        // `with_index` itself (or any other fn) compiles and passes every
        // behavioral test while silently re-serializing every index tool
        // call behind one caller's maintenance — it must fail here.
        let src = include_str!("index.rs");
        // count only PRODUCTION code: this test's own literals would
        // otherwise match (include_str! embeds the test module too)
        let prod = &src[..src.find("\n#[cfg(test)]").expect("test module marker")];
        let lock_sites: Vec<usize> = prod.match_indices("INDEX.lock()").map(|(i, _)| i).collect();
        assert_eq!(
            lock_sites.len(),
            1,
            "the global INDEX mutex must have exactly one lock site (shared_index_raw)"
        );

        let body = |marker: &str, known_line: &str| {
            let start = prod
                .find(marker)
                .unwrap_or_else(|| panic!("tripwire anchor lost: {marker}"));
            let rest = &prod[start..];
            let end = [
                rest.find("\nfn "),
                rest.find("\npub fn "),
                rest.find("\n///"),
                rest.find("\n#[cfg(test)]"),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
            let slice = &rest[..end];
            assert!(
                !slice.trim().is_empty() && slice.contains(known_line),
                "tripwire slice for {marker} is empty or off-target"
            );
            slice
        };

        // the single lock site lives inside shared_index_raw (the open
        // behind shared_index), which does no maintenance of its own
        let shared = body(
            "fn shared_index_raw(",
            "Arc::clone(guard.as_ref().unwrap())",
        );
        assert!(
            !shared.contains("ingest") && !shared.contains("refresh_fts"),
            "shared_index_raw must only open-or-clone — no maintenance under the lock"
        );

        // and with_index runs the maintenance + query WITHOUT touching the
        // global mutex (it goes through shared_index instead)
        let with = body("pub fn with_index<", "ingest_pending_if_due(&index)");
        assert!(
            !with.contains("INDEX.lock()"),
            "with_index must not hold the global INDEX mutex"
        );
        assert!(
            with.contains("shared_index()?")
                && with.contains("refresh_fts_after_settled_crawl(&index)"),
            "with_index must fetch the shared handle and run the post-settle refresh"
        );

        // ingest_pending binds the writer guard for the REST of its
        // closure. A guard scoped to the match arm (`Ok(_guard) => {}`) or
        // a `let _ = match …` binding drops it before ingest_staged and the
        // FTS optimize run, so another process's index_wipe, index_forget
        // or ingest can take the lock mid-ingest — and the regression
        // compiles without a warning. The binding is pinned here.
        let ingest = body(
            "pub fn ingest_pending(",
            "bite_index::ingest_staged_reported(",
        );
        assert!(
            ingest.contains("let _writer = match index.lock_writer()")
                && ingest.contains("Ok(guard) => guard"),
            "ingest_pending must bind the writer guard to a named `_writer`"
        );
        assert!(
            !ingest.contains("Ok(_guard) => {}")
                && !ingest.contains("Ok(_) => {}")
                && !ingest.contains("let _ = match index.lock_writer()"),
            "ingest_pending must not drop the writer guard at the match arm"
        );
        let bound = ingest
            .find("let _writer = match index.lock_writer()")
            .expect("binding present (asserted above)");
        let staged = ingest
            .find("bite_index::ingest_staged_reported(")
            .expect("ingest_staged_reported call present (asserted above)");
        let fts = ingest
            .find("refresh_fts_if_crawl_settled(index)")
            .expect("FTS refresh call present");
        assert!(
            bound < staged && staged < fts,
            "ingest_pending must take the writer lock before ingest_staged and hold it \
             through the FTS optimize"
        );
    }

    #[test]
    fn forget_lock_error_splits_a_busy_lock_from_a_lock_file_io_failure() {
        // Busy keeps the lock-error code and the retry advice.
        let busy = forget_lock_error(bite_index::LockError::Busy);
        assert_eq!(busy.code, "index_lock_error");
        assert!(busy.message.contains("retry index_forget shortly"));

        // A lock-file I/O failure is reported as what it is: the plain
        // index-error code carrying the OS text, and no retry advice for a
        // write that is not in progress.
        let io = forget_lock_error(bite_index::LockError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "permission denied",
        )));
        assert_eq!(io.code, "index_error");
        assert!(io.message.contains("permission denied"));
        assert!(!io.message.contains("retry"));

        // `forget` must route its writer lock through that split: folding
        // the match back into a single `.map_err(|e| BridgeError::new(
        // "index_lock_error", …))` compiles and passes every behavioral
        // test, and a read-only index dir again tells the client to retry
        // a write that is not in progress. (Production code only — this
        // module's own literals would otherwise match.)
        let src = include_str!("index.rs");
        let prod = &src[..src.find("\n#[cfg(test)]").expect("test module marker")];
        let start = prod.find("pub fn forget(").expect("forget present");
        let forget = &prod[start..];
        let forget = &forget[..forget.find("\n}\n").expect("forget closes at column 0")];
        assert!(
            forget.contains("index.lock_writer().map_err(forget_lock_error)?"),
            "forget must map its writer-lock error through forget_lock_error"
        );
        assert!(
            !forget.contains("LockError::Busy =>"),
            "forget must not re-inline the Busy arm"
        );
    }

    #[test]
    fn forget_filter_scopes_and_escapes() {
        assert_eq!(forget_filter(Some("mail"), None), "app = 'mail'");
        assert_eq!(forget_filter(None, Some("INBOX")), "container = 'INBOX'");
        // both scopes AND together
        assert_eq!(
            forget_filter(Some("mail"), Some("INBOX")),
            "app = 'mail' AND container = 'INBOX'"
        );
        // single quotes in names must never break out of the SQL literal
        assert_eq!(
            forget_filter(None, Some("O'Brien's")),
            "container = 'O''Brien''s'"
        );
    }

    #[test]
    fn forget_without_scope_is_refused_before_touching_the_index() {
        // no app and no container → refusal (and it must NOT open the index:
        // the call returns before with_index, so this runs on any machine)
        let out = forget(&json!({ "confirm": true })).unwrap();
        assert!(out.get("error").is_some(), "unscoped forget must refuse");
        assert!(
            out["error"].as_str().unwrap().contains("index_wipe"),
            "refusal must point at the full-reset path"
        );
        // a scope of empty strings is as good as no scope — refuse too
        let out = forget(&json!({ "app": "", "container": "" })).unwrap();
        assert!(out.get("error").is_some());
    }

    #[test]
    fn finish_purge_records_scope_before_reclaim_and_degrades_best_effort() {
        // (a) every reclaim step succeeds → no warnings, scope tombstoned
        let dir = tempfile::tempdir().expect("tempdir");
        let scopes = dir.path().join("purge-scopes.json");
        let mut ok: Vec<ReclaimStep<'_>> = ["compaction", "fts refresh", "version prune"]
            .into_iter()
            .map(|name| ReclaimStep {
                name,
                run: Box::new(|| Ok(())),
            })
            .collect();
        let out = finish_purge(
            &scopes,
            Some("mail"),
            Some("Junk"),
            7,
            json!({ "app": "mail", "container": "Junk" }),
            &mut ok,
        );
        assert!(out.get("warning").is_none(), "clean run must not warn");
        assert!(out.get("reclaim_warning").is_none());
        assert_eq!(out["deleted"], json!(7));
        assert_eq!(out["scope"]["container"], json!("Junk"));
        assert!(
            read_purge_scopes(&scopes)
                .iter()
                .any(|s| s.same_scope(Some("mail"), Some("Junk"))),
            "scope must be tombstoned on a clean run"
        );

        // (b) the FIRST reclaim step fails → the purge still returns,
        // the scope is STILL recorded, the warning names the step and
        // points at the real retry path. The ordering is pinned from
        // inside the failing step: it asserts the tombstone is already
        // on disk when it runs, so a refactor that moves the record
        // after the steps (or puts a `?` back on them) fails HERE.
        let dir = tempfile::tempdir().expect("tempdir");
        let scopes = dir.path().join("purge-scopes.json");
        let marker_path = scopes.clone();
        let failing = ReclaimStep {
            name: "compaction",
            run: Box::new(move || {
                assert!(
                    read_purge_scopes(&marker_path)
                        .iter()
                        .any(|s| s.same_scope(Some("mail"), Some("Junk"))),
                    "purge scope must be recorded BEFORE the first reclaim step"
                );
                Err("disk full mid-rewrite".to_string())
            }),
        };
        // a later step must still run after an earlier one fails —
        // best-effort, not fail-fast
        let ran_second = std::cell::Cell::new(false);
        let second = ReclaimStep {
            name: "fts refresh",
            run: Box::new(|| {
                ran_second.set(true);
                Ok(())
            }),
        };
        let out = finish_purge(
            &scopes,
            Some("mail"),
            Some("Junk"),
            3,
            json!({ "app": "mail", "container": "Junk" }),
            &mut [failing, second],
        );
        assert!(
            ran_second.get(),
            "a failed reclaim step must not skip the rest"
        );
        let warn = out["reclaim_warning"]
            .as_str()
            .expect("failed step must surface a reclaim_warning");
        assert!(
            warn.contains("compaction"),
            "warning must name the failed step"
        );
        assert!(
            warn.contains("re-run index_forget"),
            "warning must point at the real retry path"
        );
        assert_eq!(
            out["deleted"],
            json!(3),
            "deleted count survives a failed reclaim step"
        );
        assert!(
            read_purge_scopes(&scopes)
                .iter()
                .any(|s| s.same_scope(Some("mail"), Some("Junk"))),
            "scope stays recorded even when a reclaim step fails"
        );
    }

    #[test]
    fn purge_scope_tombstones_roundtrip_dedupe_and_survive_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("purge-scopes.json");
        // no file → no scopes (fresh install)
        assert!(read_purge_scopes(&path).is_empty());
        // record two scopes; re-forgetting the first must not duplicate
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, None, Some("Spam")).unwrap();
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        let scopes = read_purge_scopes(&path);
        assert_eq!(scopes.len(), 2, "dedup on (app, container)");
        assert!(scopes[0].same_scope(Some("mail"), Some("Junk")));
        assert!(scopes[1].same_scope(None, Some("Spam")));
        assert!(scopes[0].recorded_ms.is_some(), "operator context kept");
        // the file is privacy metadata (names purged mailboxes) → 0600
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "tombstone file must be 0600");
        }
        // a corrupt file degrades to "no scopes" instead of wedging ingest
        std::fs::write(&path, b"{not json").unwrap();
        assert!(read_purge_scopes(&path).is_empty());
        // and recording again over the corrupt file heals it
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        assert_eq!(read_purge_scopes(&path).len(), 1);
    }

    #[test]
    fn unforget_lifts_exactly_the_matching_tombstone_and_keeps_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("purge-scopes.json");
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, None, Some("Spam")).unwrap();
        record_purge_scope(&path, Some("calendar"), None).unwrap();

        // A wider or narrower ask is NOT the recorded identity: nothing
        // moves, and the preview says so while listing what is recorded.
        // Each byte snapshot is taken BEFORE its preview: a guard read
        // after the preview compares the file with itself.
        let bytes_before = std::fs::read(&path).unwrap();
        let preview = unforget_preview(&path, Some("mail"), None);
        assert_eq!(
            preview["would_unforget"],
            json!(0),
            "app-wide ask must not name (mail, Junk)"
        );
        assert_eq!(preview["confirm_required"], json!(true));
        assert_eq!(
            preview["recorded"].as_array().map(Vec::len),
            Some(3),
            "a miss lists the recorded scopes"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes_before,
            "a miss preview must not write either"
        );
        let (n, left) = unforget_scope(&path, Some("mail"), None).unwrap();
        assert_eq!(n, 0, "an app-wide request must not lift (mail, Junk)");
        assert_eq!(left.len(), 3, "a miss removes nothing");
        let (n, _) = unforget_scope(&path, None, Some("Junk")).unwrap();
        assert_eq!(n, 0, "a container-only request must not lift (mail, Junk)");
        assert_eq!(read_purge_scopes(&path).len(), 3);

        // The exact identity goes, its neighbours stay, the file stays 0600.
        let bytes_before = std::fs::read(&path).unwrap();
        let preview = unforget_preview(&path, Some("mail"), Some("Junk"));
        assert_eq!(preview["would_unforget"], json!(1));
        assert!(
            preview.get("recorded").is_none(),
            "a hit needs no recorded list"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes_before,
            "the preview must not write"
        );
        let (n, left) = unforget_scope(&path, Some("mail"), Some("Junk")).unwrap();
        assert_eq!(n, 1);
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|s| s.same_scope(None, Some("Spam"))));
        assert!(left.iter().any(|s| s.same_scope(Some("calendar"), None)));
        let after = read_purge_scopes(&path);
        assert_eq!(after, left, "the rewrite must round-trip what remains");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "tombstone file must stay 0600");
        }

        // The last tombstone takes the file with it: the fresh-install shape.
        assert_eq!(unforget_scope(&path, None, Some("Spam")).unwrap().0, 1);
        let (n, left) = unforget_scope(&path, Some("calendar"), None).unwrap();
        assert_eq!(n, 1);
        assert!(left.is_empty());
        assert!(
            !path.exists(),
            "no tombstones left = no file, as on a fresh install"
        );
        assert!(read_purge_scopes(&path).is_empty());
        // and a repeat against the missing file is a clean no-op
        assert_eq!(unforget_scope(&path, Some("calendar"), None).unwrap().0, 0);
    }

    #[test]
    fn unforget_names_the_wider_scopes_that_still_cover_a_lifted_scope() {
        // Overlapping tombstones are each kept (record_purge_scope dedupes
        // on exact identity only) and ingest skips a row when ANY scope
        // matches, a None field matching everything: lifting {mail, Junk}
        // while {mail} stays recorded re-imports nothing, so the output
        // must name the scopes that still cover it instead of promising
        // the rows back.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("purge-scopes.json");
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, Some("mail"), None).unwrap();
        record_purge_scope(&path, None, Some("Junk")).unwrap();
        record_purge_scope(&path, Some("calendar"), None).unwrap();

        // Preview: a hit that stays covered names the wider scopes — never
        // the exact identity itself, never an unrelated neighbour.
        let preview = unforget_preview(&path, Some("mail"), Some("Junk"));
        assert_eq!(preview["would_unforget"], json!(1));
        let covering = preview["still_covered_by"]
            .as_array()
            .expect("a covered hit carries still_covered_by");
        assert_eq!(
            covering.len(),
            2,
            "{{mail}} and {{container: Junk}} both cover it"
        );
        assert!(
            covering
                .iter()
                .any(|s| s["app"] == json!("mail") && s.get("container").is_none()),
            "{{mail}} still skips every mail row"
        );
        assert!(
            covering
                .iter()
                .any(|s| s.get("app").is_none() && s["container"] == json!("Junk")),
            "{{container: Junk}} still skips every Junk row"
        );
        assert!(
            !covering.iter().any(|s| s["app"] == json!("calendar")),
            "an unrelated app is not a cover"
        );

        // Lifting {container: Junk} leaves {mail, Junk} behind, but that
        // scope skips mail rows only — other apps' Junk rows DO return — so
        // a partial overlap is not reported as a cover.
        let preview = unforget_preview(&path, None, Some("Junk"));
        assert_eq!(preview["would_unforget"], json!(1));
        assert!(
            preview.get("still_covered_by").is_none(),
            "a partial overlap must not read as a cover"
        );

        // A miss lists the recorded scopes and names nothing as covering.
        let preview = unforget_preview(&path, Some("notes"), None);
        assert_eq!(preview["would_unforget"], json!(0));
        assert!(preview.get("still_covered_by").is_none());

        // The confirmed lift computes the same list over what remains.
        let (n, left) = unforget_scope(&path, Some("mail"), Some("Junk")).unwrap();
        assert_eq!(n, 1);
        assert_eq!(left.len(), 3);
        let covering = still_covered_by(&left, Some("mail"), Some("Junk"));
        assert_eq!(covering.len(), 2);
        // the oracle is ingest's own rule: a remaining scope covers the
        // lifted one exactly when it `matches` the lifted scope's names
        let by_matches = left
            .iter()
            .filter(|s| s.matches("mail", Some("Junk")))
            .count();
        assert_eq!(covering.len(), by_matches);

        // Once the wider scopes are lifted too, nothing covers it.
        assert_eq!(unforget_scope(&path, Some("mail"), None).unwrap().0, 1);
        assert_eq!(unforget_scope(&path, None, Some("Junk")).unwrap().0, 1);
        let left = read_purge_scopes(&path);
        assert_eq!(left.len(), 1);
        assert!(still_covered_by(&left, Some("mail"), Some("Junk")).is_empty());
    }

    #[test]
    fn unforget_names_the_narrower_scopes_that_still_skip_part_of_a_lifted_scope() {
        // Lifting {container: Junk} while {mail, Junk} stays recorded
        // re-imports every other app's Junk row but none of mail's: the
        // overlap is partial, so it is not a cover, yet a note saying
        // "its rows return" promised the mail/Junk rows back. Such scopes
        // are now named in still_partly_covered_by — in the preview and
        // over what a confirmed lift leaves behind — while an unrelated
        // container is no overlap at all.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("purge-scopes.json");
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, Some("mail"), Some("Spam")).unwrap();
        record_purge_scope(&path, Some("calendar"), None).unwrap();
        record_purge_scope(&path, None, Some("Junk")).unwrap();

        let preview = unforget_preview(&path, None, Some("Junk"));
        assert_eq!(preview["would_unforget"], json!(1));
        assert!(
            preview.get("still_covered_by").is_none(),
            "a partial overlap must not read as a cover"
        );
        let partial = preview["still_partly_covered_by"]
            .as_array()
            .expect("a partly skipped hit carries still_partly_covered_by");
        assert_eq!(
            partial.len(),
            2,
            "{{mail, Junk}} and {{calendar}} skip part of it"
        );
        assert!(
            partial
                .iter()
                .any(|s| s["app"] == json!("mail") && s["container"] == json!("Junk")),
            "{{mail, Junk}} still skips every mail/Junk row"
        );
        assert!(
            partial
                .iter()
                .any(|s| s["app"] == json!("calendar") && s.get("container").is_none()),
            "{{calendar}} still skips the calendar/Junk rows"
        );
        assert!(
            !partial.iter().any(|s| s["container"] == json!("Spam")),
            "another container is no overlap"
        );

        // A full cover stays a cover: lifting {mail, Junk} with
        // {container: Junk} recorded names it in still_covered_by and
        // nothing as a partial overlap.
        let preview = unforget_preview(&path, Some("mail"), Some("Junk"));
        let covering = preview["still_covered_by"].as_array().expect("covered");
        assert_eq!(covering.len(), 1);
        assert!(covering[0].get("app").is_none() && covering[0]["container"] == json!("Junk"));
        assert!(preview.get("still_partly_covered_by").is_none());

        // The confirmed lift computes the same lists over what remains.
        let (n, left) = unforget_scope(&path, None, Some("Junk")).unwrap();
        assert_eq!(n, 1);
        assert_eq!(left.len(), 3);
        assert!(still_covered_by(&left, None, Some("Junk")).is_empty());
        assert_eq!(still_partly_covered_by(&left, None, Some("Junk")).len(), 2);
        // and a lift nothing overlaps names nothing
        assert!(still_partly_covered_by(&left, Some("mail"), Some("Spam")).is_empty());
    }

    #[test]
    fn confirmed_unforget_output_names_the_scopes_that_still_skip_its_rows() {
        // The JSON a user reads after --yes is built after the lift: it
        // picks which keys (recorded / still_covered_by /
        // still_partly_covered_by) and which of three notes to carry. That
        // block sat inside with_index, out of every test's reach — the two
        // earlier note corrections (ecbec62, 793de15) were both made there
        // with every test green throughout. Pin all four shapes on
        // finish_unforget, the block now split out like finish_purge.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("purge-scopes.json");
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, Some("mail"), None).unwrap();
        record_purge_scope(&path, Some("calendar"), None).unwrap();

        // A miss: nothing changes, no scope keys, the recorded list and the
        // nothing-changed note.
        let bytes_before = std::fs::read(&path).unwrap();
        let miss = finish_unforget(&path, Some("notes"), None).unwrap();
        assert_eq!(miss["unforgotten"], json!(0));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes_before,
            "a miss writes nothing"
        );
        assert!(miss.get("still_covered_by").is_none());
        assert!(miss.get("still_partly_covered_by").is_none());
        assert_eq!(miss["recorded"].as_array().unwrap().len(), 3);
        assert_eq!(
            miss["note"],
            json!("no recorded purge scope matches exactly — nothing changed (bite index status lists the recorded scopes)")
        );

        // A lift nothing overlaps: the plain returns-with-the-next-full-crawl
        // note and no scope key at all.
        let plain = finish_unforget(&path, Some("calendar"), None).unwrap();
        assert_eq!(plain["unforgotten"], json!(1));
        assert_eq!(
            plain["scope"],
            json!({ "app": "calendar", "container": null })
        );
        assert!(plain.get("recorded").is_none());
        assert!(plain.get("still_covered_by").is_none());
        assert!(plain.get("still_partly_covered_by").is_none());
        assert_eq!(
            plain["note"],
            json!("the scope is no longer skipped at ingest; its rows return with the next full crawl (bite index rebuild --full)")
        );

        // A covered lift ({mail, Junk} lifted while {mail} stays): the cover
        // is named, the cover note says the rows stay out, no partial key.
        let covered = finish_unforget(&path, Some("mail"), Some("Junk")).unwrap();
        assert_eq!(covered["unforgotten"], json!(1));
        assert!(covered.get("recorded").is_none());
        let covering = covered["still_covered_by"]
            .as_array()
            .expect("a covered lift names the cover");
        assert_eq!(covering.len(), 1);
        assert!(covering[0]["app"] == json!("mail") && covering[0].get("container").is_none());
        assert!(
            covered.get("still_partly_covered_by").is_none(),
            "a full cover is not a partial overlap"
        );
        assert_eq!(
            covered["note"],
            json!("this scope's own record is lifted, but the scopes in still_covered_by still skip its rows at ingest — they stay out until those are lifted too (bite index unforget, one scope at a time; bite index wipe for a clean slate)")
        );

        // A partly covered lift ({container: Junk} lifted while {mail, Junk}
        // stays): the narrower scopes are named, the partial note promises
        // back only the rest, and there is no cover key.
        record_purge_scope(&path, Some("mail"), Some("Junk")).unwrap();
        record_purge_scope(&path, None, Some("Junk")).unwrap();
        let partial = finish_unforget(&path, None, Some("Junk")).unwrap();
        assert_eq!(partial["unforgotten"], json!(1));
        assert!(partial.get("recorded").is_none());
        assert!(
            partial.get("still_covered_by").is_none(),
            "a narrower tombstone does not cover the lifted scope"
        );
        let partly = partial["still_partly_covered_by"]
            .as_array()
            .expect("a partly skipped lift names the narrower scopes");
        assert_eq!(
            partly.len(),
            2,
            "{{mail}} and {{mail, Junk}} still skip part of it"
        );
        assert!(partly
            .iter()
            .any(|s| s["app"] == json!("mail") && s["container"] == json!("Junk")));
        assert_eq!(
            partial["note"],
            json!("this scope's own record is lifted and nothing covers all of it, but the scopes in still_partly_covered_by still skip the rows they name — those stay out until they are lifted too (bite index unforget, one scope at a time); the rest return with the next full crawl (bite index rebuild --full)")
        );
    }

    #[test]
    fn unforget_without_scope_is_refused_before_touching_anything() {
        // No scope: refused up front, before the data dir is read — a bare
        // `--yes` must never mean "lift every tombstone" (that is wipe).
        for params in [
            json!({}),
            json!({ "confirm": true }),
            json!({ "app": "  ", "container": "", "confirm": true }),
        ] {
            let out = unforget(&params).expect("refusal is a normal result");
            let err = out["error"].as_str().expect("refusal names the reason");
            assert!(err.contains("requires a scope"), "got: {err}");
            assert!(
                err.contains("index_wipe"),
                "refusal points at the complete reset"
            );
        }
    }

    #[test]
    fn kill_resolves_from_absolute_paths_only() {
        // Tripwire mirroring the ps hardening: production code must never
        // spawn `kill` by bare name — a plantable PATH binary would then own
        // the crawl liveness probe and the cancel signal.
        let src = include_str!("index.rs");
        let prod = &src[..src.find("\n#[cfg(test)]").expect("test module marker")];
        assert!(
            !prod.contains("Command::new(\"kill\")"),
            "kill must run from the absolute KILL_CANDIDATES (run_kill), never via PATH"
        );
    }

    #[test]
    fn run_kill_reports_when_no_binary_ran() {
        // unrunnable candidates → None: the UNKNOWN verdict callers must
        // fail safe on, never read as success or failure
        assert!(run_kill_from(
            &["/nonexistent/kill/a", "/nonexistent/kill/b"],
            &["-0", "1"]
        )
        .is_none());
        // the real candidates: at least one must exec and report a status
        // (signal 0 to pid 1 may pass or fail on permission — what matters
        // is that a binary RAN)
        assert!(
            run_kill_from(&KILL_CANDIDATES, &["-0", "1"]).is_some(),
            "no absolute kill candidate executed on this host"
        );
    }

    #[test]
    fn pid_alive_probes_own_process_alive() {
        // behavioral anchor for the probe: our own pid is provably alive,
        // so the absolute-path probe must agree
        assert!(pid_alive(std::process::id() as i32));
    }

    #[test]
    fn search_limit_defaults_to_20() {
        assert_eq!(search_limit(&json!({})), 20);
        assert_eq!(search_limit(&json!({ "limit": null })), 20);
        assert_eq!(search_limit(&json!({ "limit": "50" })), 20); // non-number ignored
    }

    #[test]
    fn search_limit_clamps_client_supplied_values() {
        // within range passes through
        assert_eq!(search_limit(&json!({ "limit": 1 })), 1);
        assert_eq!(search_limit(&json!({ "limit": 50 })), 50);
        assert_eq!(search_limit(&json!({ "limit": 200 })), 200);
        // above the cap clamps down (was: u64::MAX → usize cast, unbounded scan)
        assert_eq!(search_limit(&json!({ "limit": 100_000 })), 200);
        assert_eq!(search_limit(&json!({ "limit": u64::MAX })), 200);
        // zero floors to 1 (store.query() already floors; keep that contract)
        assert_eq!(search_limit(&json!({ "limit": 0 })), 1);
    }

    #[test]
    fn search_params_map_subject_body_account_to_contains_filters() {
        // subject/body/account used to be dropped entirely — search_params_to_query
        // read them into *_like fields that filter_sql never saw
        let q = search_params_to_query(&json!({
            "subject": "invoice",
            "body": "payment",
            "account": "iCloud",
            "mailbox": "INBOX"
        }));
        assert_eq!(q.title_contains.as_deref(), Some("invoice"));
        assert_eq!(q.content_contains.as_deref(), Some("payment"));
        assert_eq!(q.account.as_deref(), Some("iCloud"));
        assert_eq!(q.container.as_deref(), Some("INBOX"));
        // needles stay literal substrings — no implicit % wrapping
        let q = search_params_to_query(&json!({ "subject": "50%" }));
        assert_eq!(q.title_contains.as_deref(), Some("50%"));
    }

    #[test]
    fn unread_param_maps_to_read_inverted() {
        // unread:true must ask for UNREAD messages (read = false), matching
        // the live path; it used to map straight onto `read` and return
        // read mail — the exact opposite
        let q = search_params_to_query(&json!({ "unread": true }));
        assert_eq!(q.read, Some(false));
        let q = search_params_to_query(&json!({ "unread": false }));
        assert_eq!(q.read, Some(true));
        let q = search_params_to_query(&json!({}));
        assert_eq!(q.read, None);
    }

    #[test]
    fn skip_count_param_maps_to_skip_exact_count() {
        // default keeps the exact-total COUNT scan (current behavior);
        // skip_count:true opts out of it — total/count comes back null
        let q = search_params_to_query(&json!({}));
        assert!(!q.skip_exact_count);
        let q = search_params_to_query(&json!({ "unread": true }));
        assert!(!q.skip_exact_count);
        let q = search_params_to_query(&json!({ "skip_count": true }));
        assert!(q.skip_exact_count);
        let q = search_params_to_query(&json!({ "skip_count": false }));
        assert!(!q.skip_exact_count);
    }

    #[test]
    fn index_search_note_never_claims_an_exact_count_that_is_absent() {
        // exact total → exact-count note (skip_count irrelevant: a text
        // query never has one)
        assert_eq!(
            index_search_note(Some(42), false),
            "served from the entity index — exact count, no Apple Events"
        );
        // count skipped by request → says so
        assert_eq!(
            index_search_note(None, true),
            "served from the entity index — count skipped (skip_count), no Apple Events"
        );
        // None WITHOUT skip_count = full-text page — must not blame
        // skip_count (it was never passed) nor promise exactness
        assert_eq!(
            index_search_note(None, false),
            "served from the entity index — page only (full-text), no Apple Events"
        );
    }

    #[test]
    fn staleness_units_are_milliseconds() {
        // 90 s of age must NOT read as 24 h stale (the old ÷3600 bug fired
        // auto-refresh ~86 s after every crawl)
        assert!(!stale_after_ms(90_000, 24));
        // exactly 24 h old is stale for a 24 h threshold; 23 h is not
        assert!(stale_after_ms(24 * 3_600_000, 24));
        assert!(!stale_after_ms(23 * 3_600_000, 24));
        // never-run sentinel (u64::MAX) is always stale
        assert!(stale_after_ms(u64::MAX, 24));
    }

    #[test]
    fn auto_refresh_eligibility() {
        const H24: u64 = 24;
        const DAY_MS: u64 = 24 * 3_600_000;
        // never_run: always eligible
        assert!(respawn_eligible("never_run", 0, H24, 0));
        assert!(respawn_eligible("never_run", u64::MAX, H24, 9));
        // failed: eligible while the consecutive-failure count is low —
        // even with a fresh updated_at (its freshness must not shelter a
        // dead crawl) — but a crash loop backs off to staleness at 5
        assert!(respawn_eligible("failed", 5_000, H24, 0));
        assert!(respawn_eligible("failed", 5_000, H24, 4));
        assert!(!respawn_eligible("failed", 5_000, H24, 5));
        assert!(!respawn_eligible("failed", 5_000, H24, 9));
        // …and a stale failed state is eligible regardless of the counter
        assert!(respawn_eligible("failed", DAY_MS, H24, 9));
        // missing counter (0) keeps legacy state files working
        assert!(respawn_eligible("failed", 5_000, H24, 0));
        // cancelled is user intent: never eagerly respawned…
        assert!(!respawn_eligible("cancelled", 5_000, H24, 0));
        // …only via ordinary staleness
        assert!(respawn_eligible("cancelled", DAY_MS, H24, 0));
        // done: ordinary staleness only
        assert!(!respawn_eligible("done", 5_000, H24, 3));
        assert!(respawn_eligible("done", DAY_MS, H24, 3));
        assert!(!respawn_eligible("running", 0, H24, 0));
    }

    /// The eager bound is one number with the daemon's tick decision
    /// (`daemon::MAX_EAGER_FAILURES`): the lazy spawn retries a failed
    /// crawl below it and not at it.
    #[test]
    fn the_eager_bound_is_the_one_the_daemon_shares() {
        let bound = crate::daemon::MAX_EAGER_FAILURES;
        assert!(respawn_eligible("failed", 5_000, 24, bound - 1));
        assert!(!respawn_eligible("failed", 5_000, 24, bound));
    }

    #[test]
    fn auto_ingest_due_gate() {
        const THROTTLE: u64 = 30_000;
        // nothing staged → never due, however stale the last attempt
        assert!(!auto_ingest_due(0, u64::MAX, 0, THROTTLE));
        // staged + first-ever attempt (last = 0) → due immediately
        assert!(auto_ingest_due(0, 100_000, 3, THROTTLE));
        // within the throttle window → not due
        assert!(!auto_ingest_due(
            100_000,
            100_000 + THROTTLE - 1,
            3,
            THROTTLE
        ));
        // exactly at the interval → due
        assert!(auto_ingest_due(100_000, 100_000 + THROTTLE, 3, THROTTLE));
        // long overdue → due
        assert!(auto_ingest_due(
            100_000,
            100_000 + 10 * THROTTLE,
            3,
            THROTTLE
        ));
        // saturating math: a huge last-attempt must not panic/underflow
        assert!(!auto_ingest_due(u64::MAX, 0, 3, THROTTLE));
    }

    #[test]
    fn fts_refresh_settled_gate() {
        // live crawler: never due, whatever the state
        assert!(!fts_refresh_settled("running", true));
        assert!(!fts_refresh_settled("done", true));
        // no crawl ever recorded state (missing file): nothing to fold in
        assert!(!fts_refresh_settled("never_run", false));
        assert!(!fts_refresh_settled("unknown", false));
        // terminal states with no live crawler: due exactly once
        assert!(fts_refresh_settled("done", false));
        assert!(fts_refresh_settled("failed", false));
        assert!(fts_refresh_settled("cancelled", false));
        // running state with a DEAD crawler (crashed worker, stale pid):
        // rows may sit unindexed — still due
        assert!(fts_refresh_settled("running", false));
    }

    #[test]
    fn fts_refresh_due_marker_matching() {
        let done = r#"{"state":"done","processed":10}"#;
        // marker equals raw state → already folded in, not due
        assert!(!fts_refresh_due(done, "done", done, false));
        // any other marker (older crawl, or never written) → due
        assert!(fts_refresh_due(done, "done", "", false));
        assert!(fts_refresh_due(
            done,
            "done",
            r#"{"state":"running"}"#,
            false
        ));
        // the state comes from the caller: text parsed as unknown upstream
        // behaves exactly like an unknown state → not due
        assert!(!fts_refresh_due("garbage", "unknown", "", false));
        // and the alive gate still wins over a differing marker
        assert!(!fts_refresh_due(done, "done", "", true));
    }

    #[test]
    fn crawl_state_of_parses_state_field() {
        assert_eq!(
            crawl_state_of(r#"{"state":"done","processed":3}"#),
            "done".to_string()
        );
        assert_eq!(crawl_state_of("garbage"), "unknown".to_string());
        assert_eq!(crawl_state_of(r#"{"no_state":1}"#), "unknown".to_string());
    }

    /// int-6e1r07#ac2: why a mirror is not synced, read from the crawl
    /// state's `mirrors` record.
    #[test]
    fn mirrors_record_gives_each_mirror_its_reason() {
        const NOW: u64 = 1_800_000_000_000;
        let synced = json!({ "synced": true, "reason": null, "at_ms": NOW - 60_000, "rows": 3 });
        let pending =
            json!({ "synced": false, "reason": "pending", "at_ms": NOW - 60_000, "rows": null });
        // synced, whatever its reason says
        assert_eq!(
            mirror_reason(
                Some(&json!({ "synced": true, "reason": "pending" })),
                false,
                NOW
            ),
            None
        );
        assert_eq!(mirror_reason(Some(&synced), true, NOW), None);
        // pending: a live pass has not reached it, a dead one ended before it
        assert_eq!(
            mirror_reason(Some(&pending), true, NOW).as_deref(),
            Some("pending")
        );
        assert_eq!(
            mirror_reason(Some(&pending), false, NOW).as_deref(),
            Some("not_reached")
        );
        // the mirror's own word, as written
        for reason in [
            "needs_permission",
            "timeout",
            "read_failed",
            "write_failed",
            "full_disk_access",
            "app_not_running",
        ] {
            assert!(is_reason_token(reason), "{reason}");
            let entry = json!({ "synced": false, "reason": reason });
            assert_eq!(
                mirror_reason(Some(&entry), false, NOW).as_deref(),
                Some(reason)
            );
            assert_eq!(
                mirror_reason(Some(&entry), true, NOW).as_deref(),
                Some(reason)
            );
        }
        // a word that is not a plain token is not passed on: it could be
        // anything a file says, and reaches every client
        for word in [
            "a word this build does not know",
            "/Users/x/Library/Application Support/bite/x",
            "UPPER",
            "this_one_is_far_too_long_to_be_a_reason_token",
        ] {
            let entry = json!({ "synced": false, "reason": word });
            assert_eq!(
                mirror_reason(Some(&entry), false, NOW).as_deref(),
                Some("unknown"),
                "{word}"
            );
        }
        // a mirror synced days ago, with no crawl alive, is not current
        // (the way Mail's watermark is not); one a crawl is working on is
        let old =
            json!({ "synced": true, "reason": null, "at_ms": NOW - 3 * 86_400_000, "rows": 3 });
        assert_eq!(
            mirror_reason(Some(&old), false, NOW).as_deref(),
            Some("stale")
        );
        assert_eq!(mirror_reason(Some(&old), true, NOW), None);
        // inside the interval, and one stamped ahead of the clock, it is synced
        let ahead = json!({ "synced": true, "reason": null, "at_ms": NOW + 60_000, "rows": 3 });
        assert_eq!(mirror_reason(Some(&ahead), false, NOW), None);
        // no entry, or one that is not an entry: never crawled as far as the status can tell
        assert_eq!(
            mirror_reason(None, false, NOW).as_deref(),
            Some("never_crawled")
        );
        assert_eq!(
            mirror_reason(Some(&json!({ "synced": false })), false, NOW).as_deref(),
            Some("never_crawled")
        );
        assert_eq!(
            mirror_reason(Some(&json!("synced")), false, NOW).as_deref(),
            Some("never_crawled")
        );
        assert_eq!(
            mirror_reason(Some(&json!({ "synced": false, "reason": "" })), false, NOW).as_deref(),
            Some("never_crawled")
        );
    }

    #[test]
    fn bulk_job_note_points_at_the_real_status_tool() {
        // agents poll index_status; there is no job_status tool — the old
        // note sent them polling a name that does not exist
        assert!(BULK_JOB_NOTE.contains("index_status"));
        assert!(!BULK_JOB_NOTE.contains("job_status"));
    }

    #[test]
    fn cached_alive_verdict_caches_only_alive_within_ttl() {
        use std::cell::Cell;
        let cache: Mutex<Option<LivenessHit>> = Mutex::new(None);
        let calls = Cell::new(0u32);
        let mut alive_probe = || {
            calls.set(calls.get() + 1);
            Some(7)
        };
        // first call: cache miss → probe runs
        assert_eq!(
            cached_alive_verdict(&cache, "1234", 1_000, 5_000, &mut alive_probe),
            Some(7)
        );
        assert_eq!(calls.get(), 1);
        // same pidfile text within the TTL → served from cache, NO probe
        assert_eq!(
            cached_alive_verdict(&cache, "1234", 1_000 + 4_999, 5_000, &mut alive_probe),
            Some(7)
        );
        assert_eq!(calls.get(), 1);
        // past the TTL → stale, re-probes
        assert_eq!(
            cached_alive_verdict(&cache, "1234", 1_000 + 5_001, 5_000, &mut alive_probe),
            Some(7)
        );
        assert_eq!(calls.get(), 2);
        // different pidfile text (new worker pid) → the cache is never
        // trusted, whatever the age
        assert_eq!(
            cached_alive_verdict(&cache, "5678", 1_000 + 5_001, 5_000, &mut alive_probe),
            Some(7)
        );
        assert_eq!(calls.get(), 3);

        // a dead (None) verdict is NEVER cached: the probe runs again on
        // the very next call so stale pidfiles keep getting cleared
        let dead_calls = Cell::new(0u32);
        let mut dead_probe = || {
            dead_calls.set(dead_calls.get() + 1);
            None
        };
        assert_eq!(
            cached_alive_verdict(&cache, "1234", 0, 5_000, &mut dead_probe),
            None
        );
        assert_eq!(
            cached_alive_verdict(&cache, "1234", 1, 5_000, &mut dead_probe),
            None
        );
        assert_eq!(dead_calls.get(), 2, "a None verdict must not be cached");
    }

    #[test]
    fn spawn_cancel_bulk_paths_probe_fresh_not_cached() {
        // Tripwire pinning the safety constraint the doc comments state
        // (see `live_crawler_pid_cached`): crawl spawn, crawl cancel and
        // bulk spawn must decide on the UNCACHED identity-checked probe —
        // a TTL-stale "alive" verdict there could double-spawn crawlers
        // against Mail or signal a recycled pid. All probe fns are
        // private, so this pins the SOURCE text: swapping any of these
        // call sites to the cached variant compiles and passes every
        // behavioral test, but must fail here.
        let src = include_str!("index.rs");

        // naive body slice: from `fn <name>(` to the earliest of the next
        // top-level `\nfn `, `\n///` doc comment, or the test module —
        // the last bound keeps `fn bulk_spawn`'s slice (nothing follows
        // it but `#[cfg(test)]`) from swallowing this test's own
        // assertion strings and self-failing
        let body = |marker: &str, known_line: &str| {
            let start = src
                .find(marker)
                .unwrap_or_else(|| panic!("tripwire anchor lost: {marker}"));
            let rest = &src[start..];
            let end = [
                rest.find("\nfn "),
                rest.find("\n///"),
                rest.find("\n#[cfg(test)]"),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
            let slice = &rest[..end];
            assert!(
                !slice.trim().is_empty() && slice.contains(known_line),
                "tripwire slice for {marker} is empty or off-target — \
                 the anchor or known-line drifted"
            );
            slice
        };

        let spawn = body("fn spawn_crawl(", "\"already_running\": true");
        let cancel = body("fn cancel(", "\"no running crawler\"");
        let bulk = body("fn bulk_spawn(", "\"--bulk-op\"");

        for (name, slice) in [
            ("spawn_crawl", spawn),
            ("cancel", cancel),
            ("bulk_spawn", bulk),
        ] {
            assert!(
                slice.contains("crawl_running()") || slice.contains("live_crawler_pid()"),
                "{name} must decide on the UNCACHED liveness probe"
            );
            assert!(
                !slice.contains("crawl_running_cached()")
                    && !slice.contains("live_crawler_pid_cached()"),
                "{name} must not use the TTL-cached liveness probe"
            );
        }
    }

    /// int-qb8863#ac3: the worker is started with `--skip-mirrors` and the
    /// sources the config leaves out, in the order the config lists them,
    /// and without the flag when it leaves none out. `spawn_crawl` is the
    /// one place that builds the worker's arguments (the daemon's tick and
    /// a server's lazy start both go through it), and it reads the config
    /// from the file at every spawn: a long-lived daemon has the process's
    /// cached copy filled at its first tick, which would keep the setting
    /// it started with. A tripwire on the source, as above.
    #[test]
    fn the_worker_is_started_with_the_excluded_sources_read_fresh_at_each_spawn() {
        use bite_core::config::exclusion_from;
        let arg = |text: Option<&str>| skip_mirrors_arg(&exclusion_from(text).sources);
        assert_eq!(arg(None), None);
        assert_eq!(arg(Some("")), None);
        assert_eq!(arg(Some("index_exclude = []")), None);
        assert_eq!(
            arg(Some("index_exclude = [\"notes\", \"messages\"]")),
            Some("notes,messages".to_string())
        );
        assert_eq!(
            arg(Some("index_exclude = [\"messages\", \"notes\"]")),
            Some("messages,notes".to_string())
        );
        // A hand-edited file: what names no source is not passed on.
        assert_eq!(arg(Some("index_exclude = [\"mail\", \"x\"]")), None);
        assert_eq!(
            arg(Some("index_exclude = [\"Mail\", \"Contacts\"]")),
            Some("contacts".to_string())
        );
        // A bad key elsewhere keeps the exclusion, a string is a list, and a
        // file that is not TOML leaves every source out (fail closed).
        assert_eq!(
            arg(Some("timeout_secs = \"x\"\nindex_exclude = \"notes\"")),
            Some("notes".to_string())
        );
        assert_eq!(
            arg(Some("index_exclude = [\"notes\"")),
            Some("calendar,reminders,contacts,notes,messages".to_string())
        );

        let src = include_str!("index.rs");
        let start = src.find("fn spawn_crawl(").expect("spawn_crawl");
        let rest = &src[start..];
        let body = &rest[..rest.find("\n}\n").expect("the end of spawn_crawl")];
        assert!(
            body.contains("skip_mirrors_arg(&bite_core::config::excluded_sources().sources)"),
            "spawn_crawl must read the exclusion from the file at every spawn"
        );
        assert!(
            !body.contains("Config::cached()"),
            "spawn_crawl must not read the process's cached config"
        );
        assert_eq!(
            src.matches("\"--skip-mirrors\"").count(),
            1,
            "one place passes the flag"
        );
    }

    /// asm-zzzgf9: `index rebuild --no-body` is remembered. A rebuild with
    /// `no_body` writes the marker (0600), one without removes it, and a
    /// missing marker is nothing to remove; while it is there the worker is
    /// started with `--no-body` whatever the call passes, so the daemon's
    /// and the lazy path's `{}` keep bodies out too. A link at the marker's
    /// name counts as remembered.
    #[test]
    fn a_rebuild_without_bodies_is_remembered_until_a_rebuild_with_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path();
        assert!(!no_body_remembered(data), "nothing remembered at first");
        remember_no_body(data, false).expect("forgetting nothing is fine");
        assert!(!no_body_remembered(data));

        remember_no_body(data, true).expect("remember");
        assert!(no_body_remembered(data));
        let mode = std::fs::metadata(data.join(NO_BODY_MARKER))
            .expect("the marker")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "private like the rest of the data dir");
        remember_no_body(data, true).expect("remembering twice is fine");
        assert!(no_body_remembered(data));

        // What the daemon and a server's lazy start pass, and a rebuild's.
        assert!(worker_no_body(&json!({}), true), "remembered: no bodies");
        assert!(worker_no_body(&json!({ "full": true }), true));
        assert!(worker_no_body(&json!({ "no_body": false }), true));
        assert!(!worker_no_body(&json!({}), false), "not remembered: bodies");
        assert!(worker_no_body(&json!({ "no_body": true }), false));
        assert!(!worker_no_body(&json!({ "no_body": "yes" }), false));

        remember_no_body(data, false).expect("forget");
        assert!(
            !no_body_remembered(data),
            "a rebuild asking for bodies forgets it"
        );

        std::os::unix::fs::symlink(data.join("elsewhere"), data.join(NO_BODY_MARKER))
            .expect("a dangling link");
        assert!(no_body_remembered(data), "the doubt goes to no bodies");
    }

    /// tsk-p16wt0: only an explicit boolean sets the body choice. `no_body:
    /// true` remembers it, `no_body: false` (CLI `--with-body`) forgets it,
    /// and a rebuild that leaves it out, or passes anything else, keeps the
    /// choice as it is.
    #[test]
    fn only_an_explicit_boolean_sets_the_body_choice() {
        assert_eq!(body_choice(&json!({ "no_body": true })), Some(true));
        assert_eq!(body_choice(&json!({ "no_body": false })), Some(false));
        assert_eq!(body_choice(&json!({})), None);
        assert_eq!(body_choice(&json!({ "full": true })), None);
        for other in [json!(null), json!("false"), json!(0), json!(1), json!([])] {
            assert_eq!(body_choice(&json!({ "no_body": other })), None, "{other}");
        }
    }

    /// tsk-p16wt0: ingest is the one guarantee that bodies stay out. Both
    /// paths that ingest staged batches (the explicit one and the
    /// opportunistic one) pass `ingest_options()`, which reads the marker at
    /// every ingest, so a crawl already running when bodies were turned off,
    /// or a batch staged before, stores no Mail body either.
    #[test]
    fn every_ingest_reads_the_no_body_marker() {
        let src = include_str!("index.rs");
        let prod = &src[..src.find("#[cfg(test)]").expect("the test module")];
        assert_eq!(
            prod.matches(concat!("bite_index::ingest_staged", "("))
                .count(),
            0,
            "no ingest without the options"
        );
        // the options-taking tuple wrapper is no more a way in: both paths
        // call the reported variant, which also hands back the skipped-line
        // detail the durable record needs
        assert_eq!(
            prod.matches(concat!("bite_index::ingest_staged_with", "("))
                .count(),
            0,
            "no ingest without the skipped-line detail"
        );
        assert_eq!(
            prod.matches(concat!("bite_index::ingest_staged_reported", "("))
                .count(),
            2
        );
        assert_eq!(prod.matches("ingest_options(),").count(), 2);
        let options = &prod[prod.find("fn ingest_options()").expect("ingest_options")..];
        let options = &options[..options.find("\n}\n").expect("its end")];
        assert!(options
            .contains("mail_without_content: no_body_remembered(&bite_core::config::data_dir())"));
    }

    /// asm-zzzgf9: the marker is read in `spawn_crawl`, the one place that
    /// builds the worker's arguments, at every spawn, and only `rebuild`
    /// writes or removes it, and only on an explicit choice; `wipe` leaves
    /// it, and removes the disk pass's snapshot files. A tripwire on the
    /// source, as above.
    #[test]
    fn the_marker_is_read_at_every_spawn_and_set_only_by_a_rebuild() {
        let src = include_str!("index.rs");
        let body_of = |marker: &str| {
            let start = src.find(marker).unwrap_or_else(|| panic!("{marker}"));
            let rest = &src[start..];
            &rest[..rest.find("\n}\n").expect("the end of the fn")]
        };
        let spawn = body_of("pub(crate) fn spawn_crawl(");
        assert!(
            spawn.contains("no_body_remembered(&bite_core::config::data_dir())"),
            "spawn_crawl must read the marker at every spawn"
        );
        assert_eq!(
            src.matches(concat!("cmd.arg(", "\"--no-body\")")).count(),
            1,
            "one place passes the flag"
        );
        // Split so this test's own text does not match.
        let call = concat!(
            "remember_no_body",
            "(&bite_core::config::data_dir(), no_body)?"
        );
        let rebuild = body_of("fn rebuild(params");
        assert!(rebuild.contains(call));
        assert!(rebuild.contains("if let Some(no_body) = choice {"));
        assert_eq!(
            src.matches(concat!("remember_no_body", "(&")).count(),
            1,
            "only rebuild sets or clears the choice"
        );
        let wipe = body_of("pub fn wipe(");
        assert!(wipe.contains("remove_mail_disk_snapshot(&bite_core::config::data_dir())"));
        assert!(!wipe.contains("NO_BODY_MARKER"), "a wipe keeps the setting");
        // a live crawl is stopped and waited for before any file goes, with
        // no new one started meanwhile, and one that would not stop is said
        let stop = wipe
            .find("stop_crawl(pid)")
            .expect("wipe stops a live crawl");
        let lock = wipe
            .find("take_spawn_lock()")
            .expect("wipe holds the spawn lock");
        let files = wipe.find("with_index(").expect("the wipe itself");
        assert!(lock < stop && stop < files);
        assert!(wipe.contains("\"crawl_still_running\""));
        // turning bodies off stops a crawl that is reading them
        assert!(rebuild.contains("if choice == Some(true) {"));
        assert!(rebuild.contains("live_crawler_pid().map(|pid| (pid, stop_crawl(pid)))"));
    }

    /// `index wipe` leaves no snapshot of the disk pass behind (PRIVACY.md):
    /// the snapshot, its suspicious-removal sidecar and a snapshot left half
    /// written go; the no-body marker and other files stay.
    #[test]
    fn a_wipe_removes_the_disk_pass_snapshot_and_its_sidecar() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path();
        for name in [
            MAIL_DISK_SNAPSHOT,
            MAIL_DISK_SUSPICIOUS,
            "mail-disk-snapshot.bin.0A1B-2C3D.tmp",
            "mail-disk-suspicious.0A1B.tmp",
            NO_BODY_MARKER,
            "config.toml",
            "mail-disk-snapshot.bin.keep",
        ] {
            std::fs::write(data.join(name), b"x").expect("seed");
        }
        remove_mail_disk_snapshot(data);
        let mut left: Vec<String> = std::fs::read_dir(data)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![
                "config.toml".to_string(),
                "mail-disk-snapshot.bin.keep".to_string(),
                NO_BODY_MARKER.to_string(),
            ]
        );
        // Nothing there is nothing to do.
        remove_mail_disk_snapshot(data);
        remove_mail_disk_snapshot(&data.join("missing"));
    }

    /// The names match the Swift worker's (MailDiskCrawl.swift), which
    /// writes the files this side removes.
    #[test]
    fn the_snapshot_names_are_the_workers() {
        let swift = include_str!("../swift/Sources/BiteCrawlCore/MailDiskCrawl.swift");
        assert!(swift.contains(&format!("snapshotName = \"{MAIL_DISK_SNAPSHOT}\"")));
        assert!(swift.contains(&format!("suspiciousName = \"{MAIL_DISK_SUSPICIOUS}\"")));
    }

    /// A caller that runs work recording failures without failing (the
    /// daemon's fold) reads the list before and after. On its own thread
    /// with a deadline: the first version locked the list twice.
    #[test]
    fn a_caller_sees_the_background_failures_recorded_during_its_work() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let before = index_error_count();
            record_index_error("daemon-test", "a failure during the caller's own work");
            tx.send(index_errors_since(before))
                .expect("the caller is waiting");
        });
        let seen = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the accessors must answer, not deadlock");
        assert!(
            seen.iter()
                .any(|e| e == "daemon-test: a failure during the caller's own work"),
            "got {seen:?}"
        );
        assert!(index_errors_since(usize::MAX).is_empty());
    }

    #[test]
    fn a_fresh_pidfile_or_a_bite_parent_means_a_crawl_still_starting() {
        assert!(crawl_is_starting(4242, true));
        // No fresh pidfile and a parent that is not a bite process (this
        // test binary's is cargo or a shell): not a crawl.
        assert!(!crawl_is_starting(std::process::id() as i32, false));
        // a pid that was never one: nothing can be said
        assert_eq!(parent_is_bite(-1), None);
    }

    #[test]
    fn a_pidfile_written_moments_ago_belongs_to_a_crawl_still_starting() {
        assert!(pidfile_is_starting(Some(1_000), 1_000, CRAWL_STARTING_MS));
        assert!(pidfile_is_starting(Some(1_000), 2_999, CRAWL_STARTING_MS));
        // the window over: the probe may act on what it sees
        assert!(!pidfile_is_starting(Some(1_000), 3_000, CRAWL_STARTING_MS));
        // no stamp, or a clock that stepped back: not "just written"
        assert!(!pidfile_is_starting(None, 5_000, CRAWL_STARTING_MS));
        assert!(!pidfile_is_starting(Some(9_000), 5_000, CRAWL_STARTING_MS));
    }

    #[test]
    fn a_zombie_is_not_a_live_crawler() {
        for (line, want) in [
            (
                "S /Users/x/Library/Application Support/bite/bin/bite-crawl",
                true,
            ),
            ("R+ /x/bite-crawl", true),
            (
                "Z /Users/x/Library/Application Support/bite/bin/bite-crawl",
                false,
            ),
            ("Z+ /x/bite-crawl", false),
            ("S /x/bite-helper", false),
            ("S /x/bite-crawl-extra", true),
            ("", false),
            ("Z", false),
        ] {
            assert_eq!(live_crawl_process(line), want, "{line:?}");
        }
    }

    #[test]
    fn liveness_cache_gate_respects_key_and_ttl() {
        const TTL: u64 = CRAWLER_LIVENESS_TTL_MS;
        // same pidfile text, within the TTL (inclusive) → usable
        assert!(liveness_cache_usable(
            "1234",
            1_000,
            "1234",
            1_000 + TTL,
            TTL
        ));
        // one tick past the TTL → stale, re-probe
        assert!(!liveness_cache_usable(
            "1234",
            1_000,
            "1234",
            1_000 + TTL + 1,
            TTL
        ));
        // pidfile rewritten (new worker pid) → never trusted, whatever the age
        assert!(!liveness_cache_usable("1234", 1_000, "5678", 1_000, TTL));
        assert!(!liveness_cache_usable("1234", 1_000, "5678", 0, TTL));
        // saturating math: elapsed clamps at 0 (never panics, never wraps)
        assert!(liveness_cache_usable(
            "1234",
            u64::MAX,
            "1234",
            u64::MAX,
            TTL
        ));
        // ttl 0: only a verdict taken at this exact instant is usable
        assert!(liveness_cache_usable("1234", 1_000, "1234", 1_000, 0));
        assert!(!liveness_cache_usable("1234", 999, "1234", 1_000, 0));
    }

    #[test]
    fn crawl_state_cache_gate_respects_ttl() {
        const TTL: u64 = CRAWL_STATE_READ_TTL_MS;
        // within the TTL (inclusive) → usable
        assert!(crawl_state_cache_usable(1_000, 1_000 + TTL, TTL));
        // one tick past the TTL → stale, re-read
        assert!(!crawl_state_cache_usable(1_000, 1_000 + TTL + 1, TTL));
        // backwards wall-clock step (NTP correction, manual change) →
        // stale, never "elapsed 0 = maximally fresh"
        assert!(!crawl_state_cache_usable(1_000, 999, TTL));
        assert!(!crawl_state_cache_usable(1_000, 0, TTL));
        // same instant → usable (guard is >=, not >)
        assert!(crawl_state_cache_usable(u64::MAX, u64::MAX, TTL));
        // ttl 0: only a read taken at this exact instant is usable
        assert!(crawl_state_cache_usable(1_000, 1_000, 0));
        assert!(!crawl_state_cache_usable(999, 1_000, 0));
    }

    #[test]
    fn cached_crawl_state_raw_serves_hits_and_misses_within_ttl() {
        use std::cell::Cell;

        let cache = Mutex::new(None);
        let reads = Cell::new(0u32);
        let text = Cell::new(Some(r#"{"state":"running"}"#));

        let mut read = || {
            reads.set(reads.get() + 1);
            text.get().map(String::from)
        };

        // miss → fresh read, cached with its parsed state
        assert_eq!(
            cached_crawl_state_raw(&cache, 1_000, 5_000, &mut read),
            Some((r#"{"state":"running"}"#.to_string(), "running".to_string()))
        );
        assert_eq!(reads.get(), 1);

        // the "file" changes behind the cache: within the TTL the cached
        // text AND parsed state are served and no new read happens
        text.set(Some(r#"{"state":"done"}"#));
        assert_eq!(
            cached_crawl_state_raw(&cache, 2_000, 5_000, &mut read),
            Some((r#"{"state":"running"}"#.to_string(), "running".to_string()))
        );
        assert_eq!(reads.get(), 1, "within the TTL the read must be cached");

        // past the TTL the new text is read (and cached)
        assert_eq!(
            cached_crawl_state_raw(&cache, 1_000 + 5_000 + 1, 5_000, &mut read),
            Some((r#"{"state":"done"}"#.to_string(), "done".to_string()))
        );
        assert_eq!(reads.get(), 2);

        // a not-found (None) read is cached like a found one: within the
        // TTL the miss is served without touching the file again — the
        // opposite of the liveness verdict, whose miss must stay uncached
        let mut miss_read = || {
            reads.set(reads.get() + 1);
            None
        };
        assert_eq!(
            cached_crawl_state_raw(&cache, 12_000, 5_000, &mut miss_read),
            None
        );
        assert_eq!(
            cached_crawl_state_raw(&cache, 13_000, 5_000, &mut miss_read),
            None
        );
        assert_eq!(reads.get(), 3, "a None read must be cached within the TTL");
    }

    #[test]
    fn fold_seeded_cache_settles_the_gate_within_ttl() {
        use std::cell::Cell;

        // The fold (writer side) re-seeds the gate's cache with the text
        // it just read — otherwise a call during the crawl caches R0, the
        // crawler settles and the fold writes marker = R1, and every later
        // gate call within the TTL still compares cached R0 vs marker R1:
        // "running" + dead crawler → due → writer lock re-taken for a
        // fold that already happened.
        let cache = Mutex::new(None);
        let reads = Cell::new(0u32);
        let text = Cell::new(Some(r#"{"state":"running"}"#));

        let mut read = || {
            reads.set(reads.get() + 1);
            text.get().map(String::from)
        };

        // gate call during the crawl caches R0
        let (raw0, state0) = cached_crawl_state_raw(&cache, 1_000, 5_000, &mut read).unwrap();
        assert_eq!(state0, "running");
        assert_eq!(reads.get(), 1);

        // the crawl settles; the fold's FRESH read sees R1 and seeds the
        // cache with it (production: `seed_crawl_state_cache`)
        text.set(Some(r#"{"state":"done"}"#));
        let (raw1, state1) = store_crawl_state(&cache, read(), 2_000).unwrap();
        assert_eq!(raw1, r#"{"state":"done"}"#);
        assert_eq!(state1, "done");
        assert_eq!(reads.get(), 2);

        // within the TTL the gate now serves the SEEDED R1: against
        // marker = R1 (the fold wrote exactly that) it reports not
        // pending — no re-read, no writer lock
        let (raw, state) = cached_crawl_state_raw(&cache, 3_000, 5_000, &mut read).unwrap();
        assert_eq!(raw, r#"{"state":"done"}"#);
        assert_eq!(reads.get(), 2, "the seed must be served, not re-read");
        assert!(!fts_refresh_due(&raw, &state, &raw1, false));

        // and the guard holds: without the seed the cached R0 against
        // marker R1 would read due (running + dead crawler)
        assert!(fts_refresh_due(&raw0, &state0, &raw1, false));
    }

    #[test]
    fn fts_fold_uses_fresh_crawl_state_gate_rides_the_cache() {
        // Tripwire in the style of `spawn_cancel_bulk_paths_probe_fresh_not_cached`:
        // the READ-ONLY gate (`fts_refresh_pending`) may ride the TTL-cached
        // crawl-state text, but the authoritative fold under the writer lock
        // (`refresh_fts_if_crawl_settled`) must decide on the FRESH read —
        // caching there would write a fold marker for state text it never
        // saw. Swapping either side compiles and passes every behavioral
        // test, but must fail here. The fold must also SEED the gate's
        // cache with the text it read (so the gate agrees with the fold
        // instead of re-taking the writer lock for up to one TTL), and
        // `wipe()` must reset the cache with the file it deletes.
        let src = include_str!("index.rs");

        let body = |marker: &str, known_line: &str| {
            let start = src
                .find(marker)
                .unwrap_or_else(|| panic!("tripwire anchor lost: {marker}"));
            let rest = &src[start..];
            let end = [
                rest.find("\nfn "),
                rest.find("\n///"),
                rest.find("\n#[cfg(test)]"),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
            let slice = &rest[..end];
            assert!(
                !slice.trim().is_empty() && slice.contains(known_line),
                "tripwire slice for {marker} is empty or off-target — \
                 the anchor or known-line drifted"
            );
            slice
        };

        let fold = body("fn refresh_fts_if_crawl_settled(", "index.refresh_fts()");
        assert!(
            fold.contains("crawl_state_raw()"),
            "the writer-side fold must take the FRESH crawl-state read"
        );
        assert!(
            !fold.contains("crawl_state_raw_cached()"),
            "the writer-side fold must not consult the TTL cache"
        );
        // pin both seed sites separately: the fresh-text seed is the
        // regression this guards. A bare `seed_crawl_state_cache(` is
        // satisfied by the absent-file branch's `None` call alone, so a
        // refactor that turns the fresh path back into `crawl_state_of`
        // would pass the behavioral tests and this tripwire while the
        // gate again serves pre-fold text for up to one TTL.
        assert!(
            fold.contains("seed_crawl_state_cache(Some(raw))"),
            "the fold must seed the gate's cache with the fresh text it just read"
        );
        assert!(
            fold.contains("seed_crawl_state_cache(None)"),
            "the absent-file branch must seed the None verdict too"
        );

        let gate = body("fn fts_refresh_pending()", "fts_refresh_due");
        assert!(
            gate.contains("crawl_state_raw_cached()"),
            "the read-only gate should ride the TTL-cached read"
        );

        // and the wipe must drop the cached verdict along with crawl-state.json
        // itself: a wipe that deleted the file but left the cache serving the
        // dead crawl's state would keep the gate deciding on text from a run
        // that no longer exists — for up to one TTL after every wipe.
        // `join("crawl-state.json")` anchors the slice on the real
        // remove_file call — the bare file name also appears in the
        // comment above it, which would satisfy the guard on its own.
        let wipe = body("pub fn wipe(", "join(\"crawl-state.json\")");
        assert!(
            wipe.contains("CRAWL_STATE_CACHE.lock().unwrap() = None"),
            "wipe must drop the gate's cached crawl-state verdict"
        );
    }

    /// Serializes the tests that touch the global `LAST_INDEX_ERRORS`:
    /// libtest runs tests in parallel, and one test's push landing between
    /// another's two reads reads as a wrong count or a wrong tail.
    static LAST_ERRORS_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn index_error_record_dedupes_repeats_and_caps_length() {
        let _serial = LAST_ERRORS_TEST_LOCK.lock().unwrap();
        // NOTE: global static — tolerates entries left by other tests
        let before = LAST_INDEX_ERRORS.lock().unwrap().len();
        record_index_error("auto-ingest", "boom");
        record_index_error("auto-ingest", "boom"); // identical repeat: no stack-up
        {
            let errs = LAST_INDEX_ERRORS.lock().unwrap();
            assert_eq!(errs.len(), before + 1);
            assert_eq!(errs.last().unwrap(), "auto-ingest: boom");
        }
        // a flood of distinct failures stays capped at the tail
        for i in 0..(LAST_ERRORS_MAX * 2) {
            record_index_error("fts-refresh", &format!("e{i}"));
        }
        let errs = LAST_INDEX_ERRORS.lock().unwrap();
        assert_eq!(errs.len(), LAST_ERRORS_MAX);
        assert!(
            errs.last()
                .unwrap()
                .ends_with(&format!("e{}", LAST_ERRORS_MAX * 2 - 1)),
            "the newest failure survives the cap: {errs:?}"
        );
    }

    #[test]
    fn skipped_malformed_lines_reach_index_status_last_errors() {
        let _serial = LAST_ERRORS_TEST_LOCK.lock().unwrap();
        // NOTE: global static — the tail may already be full from the
        // dedupe test, so every assertion is on the NEWEST entry, which
        // the cap always keeps
        let total_before = SKIPPED_MALFORMED_TOTAL.load(Ordering::Relaxed);
        let (before_len, before_last) = {
            let errs = LAST_INDEX_ERRORS.lock().unwrap();
            (errs.len(), errs.last().cloned())
        };
        // a clean ingest records nothing: no standing noise on healthy polls
        note_skipped_malformed(0);
        {
            let errs = LAST_INDEX_ERRORS.lock().unwrap();
            assert_eq!(errs.len(), before_len);
            assert_eq!(errs.last().cloned(), before_last);
        }
        note_skipped_malformed(3);
        let last = LAST_INDEX_ERRORS.lock().unwrap().last().cloned();
        // NOTE: the total is process-wide, so the pin is on the DELTA
        let expected = format!(
            "{SKIPPED_NOTE_PREFIX}{} malformed line(s) from staged batches so far in this process; \
             those records are not in the index (files and line numbers are noted on stderr)",
            total_before + 3
        );
        assert_eq!(
            last.as_deref(),
            Some(expected.as_str()),
            "the entry must name the source, the running total and the consequence"
        );
    }

    #[test]
    fn repeated_skips_keep_one_entry_carrying_the_running_total() {
        let _serial = LAST_ERRORS_TEST_LOCK.lock().unwrap();
        // NOTE: global statics — pins are on the DELTA and on the number of
        // skip entries, never on an absolute total
        let total_before = SKIPPED_MALFORMED_TOTAL.load(Ordering::Relaxed);
        // a crawler bug breaking one field in each batch: three ingests,
        // each skipping a single line
        note_skipped_malformed(1);
        note_skipped_malformed(1);
        note_skipped_malformed(1);
        let errs = LAST_INDEX_ERRORS.lock().unwrap();
        let notes: Vec<&str> = errs
            .iter()
            .map(String::as_str)
            .filter(|e| e.starts_with(SKIPPED_NOTE_PREFIX))
            .collect();
        assert_eq!(
            notes.len(),
            1,
            "same-sized skips must neither collapse into one stale line nor stack up: {errs:?}"
        );
        assert!(
            notes[0].starts_with(&format!(
                "{SKIPPED_NOTE_PREFIX}{} malformed line(s)",
                total_before + 3
            )),
            "the entry carries the running total, not the last ingest's count: {}",
            notes[0]
        );
        assert_eq!(
            errs.last().map(String::as_str),
            Some(notes[0]),
            "the refreshed note is the newest event, at the tail"
        );
        drop(errs);
        // a real failure between two skips keeps its slot: the refreshed
        // note replaces only its own earlier entry
        record_index_error("auto-ingest", "real failure between skips");
        note_skipped_malformed(2);
        let errs = LAST_INDEX_ERRORS.lock().unwrap();
        assert_eq!(
            errs.iter()
                .filter(|e| e.starts_with(SKIPPED_NOTE_PREFIX))
                .count(),
            1,
            "still one skip entry: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e == "auto-ingest: real failure between skips"),
            "the real failure survives the refresh: {errs:?}"
        );
        assert_eq!(
            SKIPPED_MALFORMED_TOTAL.load(Ordering::Relaxed),
            total_before + 5,
            "the counter adds every skip"
        );
    }

    fn skipped(file: &str, lines: Vec<usize>) -> bite_index::SkippedLines {
        bite_index::SkippedLines {
            file: std::path::PathBuf::from(file),
            lines,
        }
    }

    #[test]
    fn skip_record_counts_every_line_and_keeps_where_they_were() {
        // Pure fold of the ingest passes into the durable record: totals,
        // the newest-last `recent` list with the batch BASENAME and line
        // numbers (never content), and the caps that keep the file small.
        let mut record = SkipRecord::empty();
        record_skipped_lines(&mut record, &[], 5);
        assert_eq!(record, SkipRecord::empty(), "nothing skipped: untouched");

        record_skipped_lines(
            &mut record,
            &[skipped("/data/batches/crawl-3-0.jsonl", vec![2, 3])],
            1_000,
        );
        assert_eq!(record.skipped_malformed_total, 2);
        assert_eq!(record.skipping_ingests, 1);
        assert_eq!(record.last_skip_ms, 1_000);
        assert_eq!(
            record.recent,
            vec![SkippedBatch {
                file: "crawl-3-0.jsonl".to_string(),
                lines: vec![2, 3],
                count: 2,
                at_ms: 1_000,
            }],
            "basename only — the data dir path is not recorded"
        );

        // a batch losing more lines than the record lists: `count` keeps
        // the truth, `lines` the first few
        let many: Vec<usize> = (1..=12).collect();
        record_skipped_lines(
            &mut record,
            &[skipped("/data/batches/crawl-4-0.jsonl", many.clone())],
            2_000,
        );
        assert_eq!(record.skipped_malformed_total, 14);
        assert_eq!(record.skipping_ingests, 2);
        assert_eq!(record.last_skip_ms, 2_000);
        assert_eq!(record.recent[1].lines.len(), SKIPPED_LINES_SHOWN);
        assert_eq!(record.recent[1].lines, many[..SKIPPED_LINES_SHOWN]);
        assert_eq!(record.recent[1].count, 12);
        assert_eq!(record.recent[1].at_ms, 2_000);

        // one pass, many batches: the pass counts once, the list stays
        // capped at the NEWEST entries
        let streak: Vec<_> = (0..(SKIP_RECORD_RECENT_MAX + 5))
            .map(|i| skipped(&format!("/data/batches/crawl-9-{i}.jsonl"), vec![1]))
            .collect();
        record_skipped_lines(&mut record, &streak, 3_000);
        assert_eq!(
            record.skipping_ingests, 3,
            "one pass of 25 batches is one ingest"
        );
        assert_eq!(record.skipped_malformed_total, 14 + streak.len());
        assert_eq!(record.recent.len(), SKIP_RECORD_RECENT_MAX);
        assert_eq!(
            record.recent[0].file, "crawl-9-5.jsonl",
            "the five oldest entries were evicted, the rest keep their order"
        );
        assert_eq!(record.recent.last().unwrap().file, "crawl-9-24.jsonl");
    }

    #[test]
    fn skip_record_round_trips_private_and_reads_empty_only_when_absent() {
        let base = tempfile::Builder::new()
            .prefix("bite-skip-record-")
            .tempdir()
            .unwrap();
        let path = base.path().join("state").join("ingest-stats.json");
        assert_eq!(
            read_skip_record(&path),
            SkipRead::Ready(SkipRecord::empty()),
            "missing file: nothing skipped since the last reset"
        );

        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/data/batches/crawl-1-0.jsonl", vec![7])],
            42,
        );
        write_skip_record(&path, &record).unwrap();
        assert_eq!(
            read_skip_record(&path),
            SkipRead::Ready(record),
            "the record survives a restart"
        );
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "private from creation, like the ledger");

        // bytes that are no record at all hold nothing to protect (the
        // ledger's precedent): a new record, whose total says it is a lower
        // bound because the history it replaces is gone
        for junk in [&b"{not json"[..], &b"{}"[..], &b""[..]] {
            std::fs::write(&path, junk).unwrap();
            let SkipRead::Ready(fresh) = read_skip_record(&path) else {
                panic!("junk bytes start a new record");
            };
            assert_eq!(fresh.skipped_malformed_total, 0);
            assert!(fresh.skipped_malformed_total_incomplete, "junk: {junk:?}");
        }
    }

    /// The `mirrors` record of a pass in which every mirror synced, its
    /// watermark the pass's start.
    fn mirrors_synced_at(watermark_ms: u64) -> Value {
        let entry = json!({ "synced": true, "reason": null, "at_ms": watermark_ms,
                            "rows": 1, "watermark_ms": watermark_ms });
        let mut record = serde_json::Map::new();
        record.insert("job_id".to_string(), json!("crawl-x"));
        for source in &SOURCES[1..] {
            record.insert(source.to_string(), entry.clone());
        }
        Value::Object(record)
    }

    fn done_state(job: &str, stamped_ms: u64) -> Value {
        json!({ "job_id": job, "state": "done", "mail_completed_at": stamped_ms,
                "mirrors": mirrors_synced_at(stamped_ms) })
    }

    #[test]
    fn a_finished_full_rebuild_replaces_the_old_record_and_keeps_its_own() {
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![4, 5])],
            1_000,
        );
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-1.jsonl", vec![9])],
            1_500,
        );
        assert_eq!(
            (record.skipped_malformed_total, record.skipping_ingests),
            (3, 2)
        );

        // a global full rebuild starts at 2_000: the record is only marked
        record.mark_reset_pending(2_000, false);
        assert_eq!(
            record.skipped_malformed_total, 3,
            "the mark deletes nothing"
        );
        assert_eq!(
            record.clone().settled(None, &[]),
            record,
            "no crawl state yet: nothing to settle"
        );
        // the rebuild's own first ingest skips a line while it runs
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-2-0.jsonl", vec![4])],
            2_500,
        );
        assert_eq!(record.skipped_malformed_total, 4);

        // the crawl ends: done, a watermark stamped after the mark, the
        // backfill complete (no cursor key left)
        let finished = done_state("crawl-2", 2_100);
        let settled = record.clone().settled(Some(&finished), &[]);
        assert_eq!(
            (settled.skipped_malformed_total, settled.skipping_ingests),
            (1, 1),
            "only the rebuild's own skip is counted"
        );
        assert_eq!(settled.recent.len(), 1);
        assert_eq!(settled.recent[0].file, "crawl-2-0.jsonl");
        assert_eq!(settled.last_skip_ms, 2_500);
        assert_eq!(settled.pending_reset, None);
        assert_eq!(
            settled.clone().settled(Some(&finished), &[]),
            settled,
            "settling twice changes nothing"
        );

        // a total that was a lower bound is recounted by a finished rebuild —
        // unless a pass was lost again since the mark
        let mut flagged = SkipRecord::empty();
        flagged.skipped_malformed_total_incomplete = true;
        flagged.mark_reset_pending(2_000, false);
        assert!(
            !flagged
                .clone()
                .settled(Some(&finished), &[])
                .skipped_malformed_total_incomplete
        );
        flagged.mark_total_incomplete();
        assert!(
            flagged
                .settled(Some(&finished), &[])
                .skipped_malformed_total_incomplete
        );
    }

    #[test]
    fn an_unfinished_full_rebuild_keeps_the_record() {
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![4, 5])],
            1_000,
        );
        record.mark_reset_pending(2_000, false);
        let kept = |why: &str, state: Option<Value>| {
            assert_eq!(
                record.clone().settled(state.as_ref(), &[]),
                record,
                "the record must stay: {why}"
            );
        };
        // the rebuild was cancelled, failed, was blocked or is still going
        for state in ["cancelled", "failed", "blocked", "running", "waiting_mail"] {
            kept(
                state,
                Some(json!({ "job_id": "crawl-2", "state": state, "mail_completed_at": 2_100 })),
            );
        }
        // a crawl that finished BEFORE the rebuild started is the old one
        kept(
            "watermark before the mark",
            Some(done_state("crawl-1", 1_900)),
        );
        // the catch-up window is done but the backfill still has windows to walk
        kept(
            "backfill pending",
            Some(json!({
                "job_id": "crawl-2", "state": "done", "mail_completed_at": 2_100,
                "backfill_edge_ms": 5_000_000_000_000u64, "backfill_complete": false
            })),
        );
        // a bulk job finishing replays no line
        kept("a bulk job", Some(done_state("bulk-2", 2_100)));
        // no crawl state, or one that cannot be read
        kept("no crawl state", None);
        kept("unreadable state", Some(json!({ "state": "unknown" })));
    }

    /// How long a test lets a lock it expects to be busy stay busy.
    const QUICK: std::time::Duration = std::time::Duration::from_millis(50);

    fn scratch_record(prefix: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let base = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        let path = base.path().join("ingest-stats.json");
        (base, path)
    }

    /// Two old skips (at 1_000), a mark for a reset at 2_000, and one skip
    /// of the rebuild's own (at 2_500), written to `path`.
    fn marked_record_at(path: &std::path::Path, store_rebuild: bool) -> SkipRecord {
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![4, 5])],
            1_000,
        );
        record.mark_reset_pending(2_000, store_rebuild);
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-2-0.jsonl", vec![9])],
            2_500,
        );
        write_skip_record(path, &record).unwrap();
        record
    }

    fn ready(read: SkipRead) -> SkipRecord {
        match read {
            SkipRead::Ready(record) => record,
            other => panic!("expected a readable record, got: {other:?}"),
        }
    }

    #[test]
    fn a_finished_rebuilds_reset_is_saved_the_first_time_it_is_seen() {
        // The `done` a finished rebuild leaves is overwritten by the next
        // crawl's `running` (or a bulk job's own `done`): the reset has to be
        // written down when it is first read, or the old entries come back.
        let (_base, path) = scratch_record("bite-skip-save-");
        marked_record_at(&path, false);
        let finished = done_state("crawl-2", 2_100);

        let seen = ready(current_skip_record_at(&path, Some(&finished), &[], QUICK));
        assert_eq!(
            seen.skipped_malformed_total, 1,
            "only the rebuild's own skip"
        );
        assert_eq!(seen.pending_reset, None);
        assert_eq!(
            read_skip_record(&path),
            SkipRead::Ready(seen.clone()),
            "the reset is on disk, not only in the answer"
        );

        // the next crawl starting, a bulk job ending and a crawl failing
        // cannot bring the old entries back
        for (why, state) in [
            (
                "a crawl running",
                json!({ "job_id": "crawl-3", "state": "running", "mail_completed_at": 2_100 }),
            ),
            ("a bulk job done", done_state("bulk-4", 9_000)),
            (
                "a crawl failed",
                json!({ "job_id": "crawl-5", "state": "failed" }),
            ),
        ] {
            let later = ready(current_skip_record_at(&path, Some(&state), &[], QUICK));
            assert_eq!(later, seen, "{why}");
        }
    }

    #[test]
    fn a_status_read_answers_settled_but_writes_nothing_without_the_record_lock() {
        let (_base, path) = scratch_record("bite-skip-readonly-");
        marked_record_at(&path, false);
        let before = std::fs::read(&path).unwrap();
        let finished = done_state("crawl-2", 2_100);

        let held = lock_record_file_for(&path, QUICK).expect("a free lock");
        let seen = ready(current_skip_record_at(&path, Some(&finished), &[], QUICK));
        assert_eq!(
            seen.skipped_malformed_total, 1,
            "the answer is the settled record"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "another process holds the lock: nothing is written"
        );
        drop(held);

        current_skip_record_at(&path, Some(&finished), &[], QUICK);
        assert_ne!(
            std::fs::read(&path).unwrap(),
            before,
            "with the lock free the reset is saved"
        );
    }

    #[test]
    fn the_mark_waits_a_bounded_time_for_the_record_lock_then_marks_nothing() {
        let (_base, path) = scratch_record("bite-skip-lock-");
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![4, 5])],
            1_000,
        );
        write_skip_record(&path, &record).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mark = ResetMark {
            since_ms: 2_000,
            store_rebuild: false,
            lost_before: false,
        };

        let held = lock_record_file_for(&path, QUICK).expect("a free lock");
        let started = std::time::Instant::now();
        let err = mark_reset_pending_at(&path, mark, None, &[], QUICK).unwrap_err();
        assert!(err.contains("busy"), "got: {err}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "a bounded wait, never a hang"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "no mark: the file is as it was"
        );
        drop(held);

        mark_reset_pending_at(&path, mark, None, &[], QUICK).unwrap();
        let marked = ready(read_skip_record(&path));
        assert_eq!(
            marked.pending_reset.as_ref().map(|p| p.since_ms),
            Some(2_000)
        );
        assert_eq!(
            marked.skipped_malformed_total, 2,
            "the mark deletes nothing"
        );

        // the lock file is private, and a link in its place is not followed
        use std::os::unix::fs::PermissionsExt as _;
        let lock = path.with_extension("lock");
        let mode = std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "private from creation, like the record");
        std::fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(&path, &lock).unwrap();
        assert!(
            lock_record_file_for(&path, QUICK).is_err(),
            "a link where the lock file belongs is refused"
        );
    }

    #[test]
    fn a_wipe_waits_for_a_status_that_holds_the_record_lock_and_wins_the_race() {
        // `index_status` in another process holds the file lock, has read the
        // record and is about to save the settled one back. A wipe that did
        // not wait would delete the record first, and the save-back would then
        // put the old totals over the wiped index.
        let (_base, path) = scratch_record("bite-skip-wipe-race-");
        let record = marked_record_at(&path, false);

        let held = lock_record_file_for(&path, QUICK).expect("a free lock");
        std::thread::scope(|scope| {
            let wipe = scope.spawn(|| clear_skip_record_at(&path, SKIP_LOCK_WAIT));
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(
                path.exists(),
                "the wipe waits for the lock, it does not delete first"
            );
            // the status's save-back, still under its lock
            write_skip_record(&path, &record).unwrap();
            drop(held);
            assert_eq!(wipe.join().unwrap(), Ok(()));
        });
        assert!(
            !path.exists(),
            "the wipe came last: the save-back did not survive it"
        );
        assert!(
            path.with_extension("lock").exists(),
            "the lock file stays: unlinking one another process holds would \
             let a third lock the same name and not exclude the other two"
        );
    }

    #[test]
    fn a_wipe_whose_lock_stays_busy_still_deletes_and_says_so() {
        let (_base, path) = scratch_record("bite-skip-wipe-busy-");
        marked_record_at(&path, false);

        let held = lock_record_file_for(&path, QUICK).expect("a free lock");
        let started = std::time::Instant::now();
        let err = clear_skip_record_at(&path, QUICK).unwrap_err();
        assert!(err.contains("busy"), "the error names the busy lock");
        assert!(
            err.contains("deleted anyway"),
            "the error says the record went without the lock"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "a bounded wait, never a hang"
        );
        assert!(!path.exists(), "a busy lock does not keep the record");
        drop(held);
    }

    #[test]
    fn a_wipe_of_a_missing_record_takes_no_lock_and_leaves_none_held() {
        let (_base, path) = scratch_record("bite-skip-wipe-none-");
        assert_eq!(clear_skip_record_at(&path, QUICK), Ok(()));
        assert!(
            !path.with_extension("lock").exists(),
            "a healthy install gets no lock file from a wipe"
        );

        marked_record_at(&path, false);
        assert_eq!(clear_skip_record_at(&path, QUICK), Ok(()));
        assert!(!path.exists(), "the record is gone");
        assert!(
            lock_record_file_for(&path, QUICK).is_ok(),
            "the wipe released the lock when it was done"
        );
    }

    #[test]
    fn a_finished_rebuild_waits_for_every_mirror_the_config_leaves_in() {
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![4, 5])],
            1_000,
        );
        record.mark_reset_pending(2_000, false);
        // a `done` state in which every mirror synced, with one mirror's
        // entry replaced (or removed)
        let with_mirror = |source: &str, entry: Option<Value>| {
            let mut state = done_state("crawl-2", 2_100);
            let mirrors = state["mirrors"].as_object_mut().unwrap();
            match entry {
                Some(entry) => mirrors.insert(source.to_string(), entry),
                None => mirrors.remove(source),
            };
            state
        };
        let settles = |state: &Value, excluded: &[&str]| {
            let excluded: Vec<String> = excluded.iter().map(|name| name.to_string()).collect();
            record
                .clone()
                .settled(Some(state), &excluded)
                .pending_reset
                .is_none()
        };
        let not_synced = |reason: &str| {
            json!({ "synced": false, "reason": reason, "at_ms": 2_100, "rows": 0,
                    "watermark_ms": 1_000 })
        };

        assert!(
            settles(&done_state("crawl-2", 2_100), &[]),
            "every mirror synced"
        );
        // a mirror that did not sync in the pass: a delta pass never re-reads
        // its old items, so the lines it lost are still lost
        for (source, reason) in [
            ("notes", "app_not_running"),
            ("messages", "full_disk_access"),
            ("calendar", "timed_out"),
        ] {
            let state = with_mirror(source, Some(not_synced(reason)));
            assert!(!settles(&state, &[]), "{source}: {reason}");
            assert!(
                settles(&state, &[source]),
                "{source} is left out: nothing to wait for"
            );
            assert!(
                !settles(&state, &["contacts"]),
                "leaving out another does not help"
            );
        }
        assert!(
            !settles(&with_mirror("notes", None), &[]),
            "a mirror with no entry has not synced"
        );
        let stale = json!({ "synced": true, "reason": null, "at_ms": 1_900, "rows": 4,
                            "watermark_ms": 1_900 });
        assert!(
            !settles(&with_mirror("messages", Some(stale)), &[]),
            "synced, but in a pass that began before the mark"
        );
        assert!(
            !settles(
                &json!({ "job_id": "crawl-2", "state": "done", "mail_completed_at": 2_100 }),
                &[]
            ),
            "a state with no mirrors record says nothing about them"
        );
    }

    #[test]
    fn a_crawl_that_is_not_a_global_full_ends_a_pending_reset_and_keeps_the_entries() {
        let (_base, path) = scratch_record("bite-skip-abandon-");
        let pending = marked_record_at(&path, false);
        let cancelled =
            json!({ "job_id": "crawl-2", "state": "cancelled", "mail_completed_at": 2_100 });

        // a global full rebuild (or a bulk job) starting leaves the mark be
        settle_skip_record_at(&path, Some(&cancelled), &[], false, QUICK).unwrap();
        assert_eq!(
            read_skip_record(&path),
            SkipRead::Ready(pending.clone()),
            "only a spawn that is not a global full abandons"
        );

        // a delta crawl starting while the rebuild is unsettled: the mark
        // goes, every entry stays
        settle_skip_record_at(&path, Some(&cancelled), &[], true, QUICK).unwrap();
        let after = ready(read_skip_record(&path));
        assert_eq!(after.pending_reset, None);
        assert_eq!(
            (after.skipped_malformed_total, after.skipping_ingests),
            (pending.skipped_malformed_total, pending.skipping_ingests)
        );
        assert_eq!(after.recent, pending.recent);
        assert_eq!(after.last_skip_ms, pending.last_skip_ms);

        // the daemon's own store rebuild is not ended by the crawl it was for
        let marked = marked_record_at(&path, true);
        settle_skip_record_at(&path, Some(&cancelled), &[], true, QUICK).unwrap();
        assert_eq!(read_skip_record(&path), SkipRead::Ready(marked));

        // a rebuild that DID finish is applied, whatever spawns next
        marked_record_at(&path, false);
        let finished = done_state("crawl-2", 2_100);
        settle_skip_record_at(&path, Some(&finished), &[], true, QUICK).unwrap();
        let applied = ready(read_skip_record(&path));
        assert_eq!(applied.skipped_malformed_total, 1, "the reset applies");
        assert_eq!(applied.pending_reset, None);

        // no record: nothing to do, and a healthy install gets no lock file
        let (_none, absent) = scratch_record("bite-skip-none-");
        settle_skip_record_at(&absent, None, &[], true, QUICK).unwrap();
        assert!(!absent.exists() && !absent.with_extension("lock").exists());
    }

    #[test]
    fn the_store_rebuild_flag_is_written_only_when_set() {
        let mut record = SkipRecord::empty();
        record.mark_reset_pending(2_000, false);
        let plain = serde_json::to_string(&record).unwrap();
        assert!(
            !plain.contains("store_rebuild"),
            "a `--full` mark keeps the earlier shape: {plain}"
        );
        assert_eq!(serde_json::from_str::<SkipRecord>(&plain).unwrap(), record);
        record.mark_reset_pending(2_000, true);
        let flagged = serde_json::to_string(&record).unwrap();
        assert!(flagged.contains("\"store_rebuild\":true"), "{flagged}");
        assert_eq!(
            serde_json::from_str::<SkipRecord>(&flagged).unwrap(),
            record
        );
    }

    #[test]
    fn a_rebuild_marks_a_record_that_is_only_a_lower_bound_and_recounts_it() {
        let (_base, path) = scratch_record("bite-skip-lower-bound-");
        let mark = |lost_before: bool| ResetMark {
            since_ms: 2_000,
            store_rebuild: false,
            lost_before,
        };
        let finished = done_state("crawl-2", 2_100);

        // junk bytes read as a new record, flagged incomplete, total 0
        std::fs::write(&path, b"{not json").unwrap();
        mark_reset_pending_at(&path, mark(false), None, &[], QUICK).unwrap();
        assert!(
            ready(read_skip_record(&path)).pending_reset.is_some(),
            "a record that is only a lower bound is marked too"
        );
        let done = ready(current_skip_record_at(&path, Some(&finished), &[], QUICK));
        assert!(
            !done.skipped_malformed_total_incomplete,
            "the finished rebuild recounted everything"
        );

        // a pass lost before the mark goes into the record: the rebuild
        // re-crawls it, so only a pass lost AFTER the mark is a loss
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/b/crawl-1-0.jsonl", vec![1])],
            1_000,
        );
        write_skip_record(&path, &record).unwrap();
        mark_reset_pending_at(&path, mark(true), None, &[], QUICK).unwrap();
        let marked = ready(read_skip_record(&path));
        assert!(
            marked.skipped_malformed_total_incomplete,
            "a lower bound at the mark"
        );
        assert!(!marked.pending_reset.unwrap().lost_since);
        let done = ready(current_skip_record_at(&path, Some(&finished), &[], QUICK));
        assert!(!done.skipped_malformed_total_incomplete);
        assert_eq!(done.skipped_malformed_total, 0);

        // nothing held, nothing lost, nothing pending: no mark, no lock file
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("lock")).unwrap();
        mark_reset_pending_at(&path, mark(false), None, &[], QUICK).unwrap();
        assert!(!path.exists() && !path.with_extension("lock").exists());
        write_skip_record(&path, &SkipRecord::empty()).unwrap();
        let before = std::fs::read(&path).unwrap();
        mark_reset_pending_at(&path, mark(false), None, &[], QUICK).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "an empty record is not marked"
        );
    }

    #[test]
    fn a_skip_record_that_is_no_plain_file_of_a_sane_size_is_refused_unread() {
        let base = tempfile::Builder::new()
            .prefix("bite-skip-guard-")
            .tempdir()
            .unwrap();
        let path = base.path().join("ingest-stats.json");
        let refusal = |read: SkipRead| match read {
            SkipRead::Refused(why) => why,
            other => panic!("expected a refusal, got: {other:?}"),
        };

        // a file somebody filled
        std::fs::write(&path, vec![b' '; (1 << 20) + 1]).unwrap();
        assert!(refusal(read_skip_record(&path)).contains("plain state file"));
        // a link, even to a perfectly good record
        let target = base.path().join("elsewhere.json");
        write_skip_record(&target, &SkipRecord::empty()).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(refusal(read_skip_record(&path)).contains("plain state file"));
        // a directory
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(refusal(read_skip_record(&path)).contains("plain state file"));
        // and an ordinary record still reads
        std::fs::remove_dir(&path).unwrap();
        write_skip_record(&path, &SkipRecord::empty()).unwrap();
        assert_eq!(
            read_skip_record(&path),
            SkipRead::Ready(SkipRecord::empty())
        );
    }

    #[test]
    fn an_unreadable_skip_record_is_refused_and_never_overwritten() {
        let base = tempfile::Builder::new()
            .prefix("bite-skip-refuse-")
            .tempdir()
            .unwrap();
        let path = base.path().join("ingest-stats.json");
        let batch = [skipped("/b/crawl-5-0.jsonl", vec![1])];

        // a format this build does not know: refused whole, bytes untouched
        let newer = br#"{"version":99,"skipped_malformed_total":5}"#;
        std::fs::write(&path, newer).unwrap();
        assert!(matches!(read_skip_record(&path), SkipRead::Refused(_)));
        let err = persist_skips(&path, None, &[], &batch, 7, false).unwrap_err();
        assert!(err.contains("version 99"), "got: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), newer, "never replaced");

        // a read error that is not NotFound (a directory where the file
        // belongs): refused as well, nothing written over it
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let read = read_skip_record(&path);
        assert!(matches!(read, SkipRead::Refused(_)), "got: {read:?}");
        assert!(persist_skips(&path, None, &[], &batch, 7, false).is_err());
        assert!(path.is_dir(), "still the directory it was");

        // the status reports it instead of leaving the keys out
        let mut out = json!({ "total": 3 });
        add_durable_skips(&mut out, &read);
        let note = out["skipped_malformed_unreadable"].as_str().unwrap();
        assert!(note.contains(SKIP_RECORD_FILE), "got: {note}");
        assert!(out.get("skipped_malformed_total").is_none(), "got: {out}");
    }

    #[test]
    fn a_lost_pass_makes_the_total_a_lower_bound_and_the_status_says_so() {
        let base = tempfile::Builder::new()
            .prefix("bite-skip-lost-")
            .tempdir()
            .unwrap();
        let path = base.path().join("ingest-stats.json");
        let status_of = |path: &std::path::Path| {
            let mut out = json!({});
            add_durable_skips(&mut out, &read_skip_record(path));
            out
        };

        persist_skips(
            &path,
            None,
            &[],
            &[skipped("/b/crawl-1-0.jsonl", vec![1, 2])],
            10,
            false,
        )
        .unwrap();
        assert!(
            status_of(&path)
                .get("skipped_malformed_total_incomplete")
                .is_none(),
            "a healthy total carries no flag"
        );

        // an earlier pass could not be written (`lost_before`): the next
        // write that lands says the total is short from now on
        persist_skips(
            &path,
            None,
            &[],
            &[skipped("/b/crawl-1-2.jsonl", vec![3])],
            20,
            true,
        )
        .unwrap();
        let out = status_of(&path);
        assert_eq!(out["skipped_malformed_total"], 3);
        assert_eq!(out["skipped_malformed_total_incomplete"], true);

        // and it is sticky across later healthy writes
        persist_skips(
            &path,
            None,
            &[],
            &[skipped("/b/crawl-1-3.jsonl", vec![1])],
            30,
            false,
        )
        .unwrap();
        let out = status_of(&path);
        assert_eq!(out["skipped_malformed_total"], 4);
        assert_eq!(out["skipped_malformed_total_incomplete"], true);
    }

    #[test]
    fn index_status_carries_the_durable_skip_total_only_when_lines_were_skipped() {
        // healthy output stays key-stable: no record, no keys
        let mut out = json!({ "total": 3 });
        add_durable_skips(&mut out, &SkipRead::Ready(SkipRecord::empty()));
        assert!(out.get("skipped_malformed_total").is_none(), "got: {out}");
        assert!(out.get("skipped_malformed_recent").is_none(), "got: {out}");

        // skipped lines: the durable total and WHERE, across restarts
        let mut record = SkipRecord::empty();
        record_skipped_lines(
            &mut record,
            &[skipped("/data/batches/crawl-2-0.jsonl", vec![2, 3])],
            9,
        );
        let mut out = json!({ "total": 3 });
        add_durable_skips(&mut out, &SkipRead::Ready(record));
        assert_eq!(out["skipped_malformed_total"], 2);
        assert_eq!(
            out["skipped_malformed_recent"],
            json!([{ "file": "crawl-2-0.jsonl", "lines": [2, 3], "count": 2, "at_ms": 9 }])
        );
        assert_eq!(out["total"], 3, "the rest of the status is untouched");
    }

    #[test]
    fn only_a_global_full_rebuild_resets_the_skip_record() {
        // the whole corpus is re-crawled → the counts restart with it
        assert!(full_rebuild_resets_skip_record(&json!({ "full": true })));
        assert!(full_rebuild_resets_skip_record(
            &json!({ "full": true, "mailbox": "" })
        ));
        // a mailbox-filtered rebuild re-emits ONE mailbox: the other
        // mailboxes' skips are still missing records and must stay recorded
        assert!(!full_rebuild_resets_skip_record(
            &json!({ "full": true, "mailbox": "Work" })
        ));
        // a delta crawl changes nothing
        assert!(!full_rebuild_resets_skip_record(&json!({})));
        assert!(!full_rebuild_resets_skip_record(
            &json!({ "full": false, "window_days": 7 })
        ));
    }

    #[test]
    fn skipped_line_paths_persist_the_record_and_wipe_removes_it() {
        // Tripwire: every ingest path must run its skips through the
        // durable record (`record_skipped_malformed`), never the bare
        // count-only API — a path that calls `note_skipped_malformed`
        // alone compiles and passes every behavioral test while leaving no
        // trace after a restart. `wipe` and the global full rebuild are the
        // two resets; `status` is the one reader.
        let src = include_str!("index.rs");
        let prod = &src[..src.find("\n#[cfg(test)]").expect("test module marker")];
        let body = |marker: &str, known_line: &str| {
            let start = prod
                .find(marker)
                .unwrap_or_else(|| panic!("tripwire anchor lost: {marker}"));
            let rest = &prod[start..];
            let end = [
                rest.find("\nfn "),
                rest.find("\npub fn "),
                rest.find("\n///"),
                rest.find("\n#[cfg(test)]"),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
            let slice = &rest[..end];
            assert!(
                !slice.trim().is_empty() && slice.contains(known_line),
                "tripwire slice for {marker} is empty or off-target"
            );
            slice
        };
        assert!(
            !prod.contains("bite_index::ingest_staged("),
            "the count-only API must not be called: the skip detail would be lost"
        );
        for path in ["fn ingest_pending_if_due(", "pub fn ingest_pending("] {
            let slice = body(path, "ingest_staged_reported(");
            assert_eq!(
                slice.matches("record_skipped_malformed(&report)").count(),
                1,
                "{path} must persist the skip record exactly once: {slice}"
            );
            assert!(
                !slice.contains("note_skipped_malformed("),
                "{path} must not bypass the durable record with the bare note"
            );
        }
        // the record is written where the ingest ran, never only read
        let recorder = body("fn record_skipped_malformed(", "persist_skips(");
        assert!(recorder.contains("note_skipped_malformed(report.skipped_malformed)"));
        assert!(
            recorder.contains("SKIP_RECORD_LOCK.lock()"),
            "the fold runs under the record lock"
        );
        let persister = body("fn persist_skips(", "write_skip_record(path, &record)");
        assert!(
            persister.contains("SkipRead::Refused"),
            "a record that could not be read is refused, never overwritten"
        );
        let status = body(
            "pub fn status(",
            "add_durable_skips(&mut out, &current_skip_record())",
        );
        assert!(
            status.contains("LAST_INDEX_ERRORS.lock()"),
            "the process-local note stays beside it"
        );
        let wipe = body("pub fn wipe(", "clear_skip_record()");
        assert!(
            wipe.contains("crawl-state.json"),
            "the reset set stays together"
        );
        // the delete takes the process lock, then the record's file lock, and
        // only then removes the file; a busy lock is said, never silent
        let wiper = body("fn clear_skip_record(", "clear_skip_record_at(");
        let in_wiper = |needle: &str| {
            wiper
                .find(needle)
                .unwrap_or_else(|| panic!("clear_skip_record lost: {needle}"))
        };
        assert!(
            in_wiper("SKIP_RECORD_LOCK.lock()") < in_wiper("clear_skip_record_at("),
            "the wipe's delete runs under the process lock"
        );
        assert!(
            wiper.contains("record_index_error(\"ingest-stats\""),
            "a wipe that could not take the file lock says so in last_errors"
        );
        let deleter = body("fn clear_skip_record_at(", "remove_file(path)");
        let in_deleter = |needle: &str| {
            deleter
                .find(needle)
                .unwrap_or_else(|| panic!("clear_skip_record_at lost: {needle}"))
        };
        assert!(
            in_deleter("lock_record_file_for(") < in_deleter("remove_file(path)"),
            "the file lock is taken before the record is deleted"
        );
        assert!(
            !deleter.contains("remove_file(path.with_extension"),
            "the lock file itself is never unlinked"
        );
        let spawn = body("fn spawn_crawl(", "full_rebuild_resets_skip_record(params)");
        let at = |needle: &str| {
            spawn
                .find(needle)
                .unwrap_or_else(|| panic!("spawn_crawl lost: {needle}"))
        };
        assert!(
            !spawn.contains("skip_record_path()") && !spawn.contains("remove_file("),
            "a spawn never deletes the record: the reset waits for the crawl to finish"
        );
        assert!(
            at("full_rebuild_resets_skip_record(params)") < at(".spawn()"),
            "the mark's clock is taken before the crawler exists"
        );
        assert!(
            at("ingest_pending().ok()") < at("mark_skip_reset_pending(since_ms"),
            "a global full rebuild ingests the leftover batches BEFORE its mark, so their skips belong to the old record"
        );
        assert!(
            at("settle_skip_record_for_spawn(") < at(".spawn()"),
            "the reset a finished rebuild earned is saved before the next worker overwrites the `done` it rests on"
        );
        assert!(
            at("crawl_running()") < at("settle_skip_record_for_spawn(!global_full)"),
            "the settle runs once no crawler is alive, under the spawn lock"
        );
        // a bulk job saves a finished rebuild's reset too, and never ends a
        // pending one: it re-crawls nothing
        let bulk = body("fn bulk_spawn(", "settle_skip_record_for_spawn(false)");
        assert!(
            bulk.find("crawl_running()").unwrap()
                < bulk.find("settle_skip_record_for_spawn(false)").unwrap()
                && bulk.find("settle_skip_record_for_spawn(false)").unwrap()
                    < bulk.find(".spawn()").unwrap(),
            "bulk_spawn settles after its running check and before its worker starts"
        );
        assert!(
            !bulk.contains("settle_skip_record_for_spawn(true)"),
            "a bulk job never ends a pending reset"
        );
        // the daemon's own store rebuild marks the reset where it clears the
        // crawl state, under the spawn lock it holds
        let cleared = body(
            "fn clear_crawl_state_after_rebuild(",
            "mark_skip_reset_pending(now_ms(), true)",
        );
        let at_cleared = |needle: &str| {
            cleared
                .find(needle)
                .unwrap_or_else(|| panic!("clear_crawl_state_after_rebuild lost: {needle}"))
        };
        assert!(
            at_cleared("take_spawn_lock()") < at_cleared("mark_skip_reset_pending(now_ms(), true)")
                && at_cleared("mark_skip_reset_pending(now_ms(), true)")
                    < at_cleared("record[\"crawl_state_cleared\"] = json!(true)"),
            "the store rebuild's mark is made under the spawn lock, before the rebuild is recorded as cleared"
        );
    }

    mod status {
        use super::*;

        // ── `bite index status`: the present, the leftovers, coverage, the indexer, the hint ──

        use crate::daemon::{Action, Heartbeat};
        use crate::login_item::{AgentStatus, State};

        const NOW: u64 = 1_733_700_400_000;
        const MINUTE: u64 = 60_000;
        const DAY: u64 = 86_400_000;

        fn rfc3339(ms: u64) -> String {
            chrono::DateTime::from_timestamp_millis(ms as i64)
                .expect("a timestamp in range")
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        }

        fn stats(per_app: &[(&str, usize)]) -> bite_index::IndexStats {
            bite_index::IndexStats {
                total: per_app.iter().map(|(_, rows)| rows).sum(),
                per_app: per_app
                    .iter()
                    .map(|(app, rows)| (app.to_string(), *rows))
                    .collect(),
                newest_updated_ms: None,
                fts_indexed: true,
                mail_oldest_updated_ms: None,
                mail_newest_updated_ms: None,
            }
        }

        fn agent(state: State, alive: bool, pid: u32) -> AgentStatus {
            AgentStatus {
                available: state != State::Unavailable,
                installed: matches!(state, State::Starting | State::Running | State::NotRunning),
                alive,
                pid: alive.then_some(pid),
                version: alive.then(|| "0.6.0".to_string()),
                by_hand: false,
                state,
                label: Some(crate::login_item::LABEL),
                plist: None,
                // What `bite daemon status` names; never repeated here.
                program: Some("/Users/x/.cargo/bin/bite".to_string()),
                tick_age_ms: None,
            }
        }

        fn beat(tick_ms: u64, by_launchd: bool) -> Heartbeat {
            Heartbeat {
                last_tick_ms: tick_ms,
                action: Action::None,
                pid: 4242,
                version: "0.6.0".to_string(),
                crawl_started_ms: None,
                silent_failures: 0,
                detail: json!({}),
                by_launchd: Some(by_launchd),
                install_failures: 0,
                install_last_ms: None,
                unreadable_since_ms: None,
            }
        }

        /// A finished crawl written at `at_ms`, watermark included.
        fn done(at_ms: u64) -> Value {
            json!({
                "job_id": "crawl-1", "state": "done", "processed": 5, "found": 4,
                "window": "seed", "skipped": 0, "failures": 0,
                "updated_at": rfc3339(at_ms), "mail_completed_at": at_ms,
            })
        }

        /// A mirror's entry in the `mirrors` record.
        fn entry(synced: bool, reason: Option<&str>) -> Value {
            json!({
                "synced": synced,
                "reason": reason,
                "at_ms": NOW - MINUTE,
                "rows": if synced { json!(3) } else { Value::Null },
            })
        }

        /// A `mirrors` record of the latest pass.
        fn record(sources: &[(&str, Value)]) -> Value {
            let mut record = json!({ "job_id": "crawl-2" });
            for (source, entry) in sources {
                record[*source] = entry.clone();
            }
            record
        }

        /// A finished crawl whose state was written `age_ms` ago, with its
        /// watermark as old, carrying `mirrors`.
        fn passed(age_ms: u64, mirrors: Option<Value>) -> Value {
            let mut file = done(NOW - age_ms);
            if let Some(mirrors) = mirrors {
                file["mirrors"] = mirrors;
            }
            file
        }

        /// One situation the status is read in.
        struct Situation {
            stats: bite_index::IndexStats,
            file: Option<Value>,
            alive: bool,
            agent: AgentStatus,
            beat: Option<Heartbeat>,
            staged: usize,
            quarantined: usize,
            last_errors: Vec<String>,
            purge_scopes: Vec<bite_index::PurgeScope>,
            jobs: Value,
            access_granted_ms: Option<u64>,
            rebuilt: Option<Rebuilt>,
            excluded: Vec<String>,
            config_unreadable: bool,
            no_body: bool,
        }

        impl Situation {
            fn new(file: Option<Value>) -> Self {
                Situation {
                    stats: stats(&[("mail", 12)]),
                    file,
                    alive: false,
                    agent: agent(State::NotInstalled, false, 0),
                    beat: None,
                    staged: 0,
                    quarantined: 0,
                    last_errors: Vec::new(),
                    purge_scopes: Vec::new(),
                    jobs: json!({ "jobs": [], "pending_batches": 0 }),
                    access_granted_ms: None,
                    rebuilt: None,
                    excluded: Vec::new(),
                    config_unreadable: false,
                    no_body: false,
                }
            }

            /// What `bite index status` prints in this situation.
            fn status(&self) -> Value {
                with_purge_scopes(
                    status_json(StatusParts {
                        stats: &self.stats,
                        staged: self.staged,
                        quarantined: self.quarantined,
                        crawl_state: self.file.clone(),
                        alive: self.alive,
                        jobs: self.jobs.clone(),
                        last_errors: &self.last_errors,
                        agent: &self.agent,
                        beat: self.beat.clone(),
                        failure_backoff_ms: 24 * 60 * MINUTE,
                        access_granted_ms: self.access_granted_ms,
                        uid: 501,
                        rebuilt: self.rebuilt.clone(),
                        excluded: &self.excluded,
                        config_unreadable: self.config_unreadable,
                        no_body: self.no_body,
                        now_ms: NOW,
                    }),
                    &self.purge_scopes,
                )
            }

            fn hint(&self) -> String {
                self.status()["hint"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            }
        }

        /// An object's key names, sorted: what a reader can rely on whatever
        /// the order of the map.
        fn sorted_keys(v: &Value) -> Vec<String> {
            let mut keys: Vec<String> = v
                .as_object()
                .unwrap_or_else(|| panic!("an object, got {v}"))
                .keys()
                .cloned()
                .collect();
            keys.sort();
            keys
        }

        /// `indexer.next` when nothing is scheduled.
        fn wait() -> Value {
            json!({ "action": "wait", "at_ms": null, "in_ms": null, "held_by": null })
        }

        /// int-41hzr6#ac2 (the goal's own check: a dead crawl's `waiting_mail`,
        /// attempt 272, can no longer be shown as the current state) and
        /// int-6e1r07#ac1: with no crawler alive, `crawl.state` is `idle` and
        /// `crawl.alive` is false, and what the last crawl left is history under
        /// `last_crawl` with its age: nothing of it is printed as the present.
        #[test]
        fn status_json_reports_a_dead_crawl_as_idle_and_its_leftovers_under_last_crawl() {
            // the case the intent was written for: a crawl dead for eleven days
            // that still showed `waiting_mail`, attempt 272 of 1440
            let eleven_days_ago = NOW - 11 * DAY;
            let mut s = Situation::new(Some(json!({
                "job_id": "crawl-272", "state": "waiting_mail", "processed": 0, "found": 0,
                "window": "attempt 272/1440 — Mail is not running", "failures": 272,
                "updated_at": rfc3339(eleven_days_ago),
            })));
            let v = s.status();
            assert_eq!(
                v["crawl"],
                json!({ "alive": false, "state": "idle" }),
                "{v}"
            );
            assert_eq!(
                v["crawl"].as_object().unwrap().len(),
                2,
                "idle says nothing else"
            );
            let last = &v["last_crawl"];
            assert_eq!(last["state"], "waiting_mail");
            assert_eq!(last["job_id"], "crawl-272");
            assert_eq!(last["window"], "attempt 272/1440 — Mail is not running");
            assert_eq!(last["updated_at"], rfc3339(eleven_days_ago));
            assert_eq!(last["failures"], 272);
            assert_eq!(last["age_ms"], 11 * DAY);
            assert_eq!(
                sorted_keys(last),
                [
                    "age_ms",
                    "failures",
                    "found",
                    "job_id",
                    "processed",
                    "state",
                    "updated_at",
                    "window"
                ]
            );
            assert!(
                !v["crawl"].to_string().contains("waiting_mail"),
                "nothing of the leftover is the present"
            );

            // the leftover of a crawl that ended
            s.file = Some(done(NOW - 3 * DAY));
            let v = s.status();
            assert_eq!(v["last_crawl"]["state"], "done");
            assert_eq!(v["last_crawl"]["age_ms"], 3 * DAY);
            assert_eq!(v["last_crawl"]["processed"], 5);
            assert_eq!(v["last_crawl"]["found"], 4);

            // never crawled: no last crawl at all
            s.file = None;
            let v = s.status();
            assert_eq!(v["crawl"], json!({ "alive": false, "state": "idle" }));
            assert!(
                v.get("last_crawl").is_none(),
                "a never-crawled install has no last crawl: {v}"
            );

            // a file that cannot be read says so, and nothing else about itself
            s.file = Some(json!({ "state": "unknown" }));
            let last = s.status()["last_crawl"].clone();
            assert_eq!(last["state"], "unknown");
            for key in [
                "job_id",
                "window",
                "updated_at",
                "age_ms",
                "failures",
                "processed",
                "found",
            ] {
                assert!(
                    last[key].is_null(),
                    "{key} of an unreadable crawl state: {last}"
                );
            }
        }

        /// int-6e1r07#ac1: while a crawler is alive its state is the present,
        /// under `crawl`, with its progress; there is no `last_crawl`.
        #[test]
        fn status_json_reports_a_live_crawl_under_crawl_with_no_last_crawl() {
            let mut s = Situation::new(Some(json!({
                "job_id": "crawl-9", "state": "running", "processed": 1200, "found": 1180,
                "window": "1733600000000-1733700000000", "failures": 0,
                "updated_at": rfc3339(NOW - 3_000),
            })));
            s.alive = true;
            let v = s.status();
            let crawl = &v["crawl"];
            assert_eq!(crawl["alive"], true);
            assert_eq!(crawl["state"], "running");
            assert_eq!(crawl["processed"], 1200);
            assert_eq!(crawl["found"], 1180);
            assert_eq!(crawl["job_id"], "crawl-9");
            assert_eq!(crawl["window"], "1733600000000-1733700000000");
            assert_eq!(crawl["age_ms"], 3_000);
            assert_eq!(
                sorted_keys(crawl),
                [
                    "age_ms",
                    "alive",
                    "failures",
                    "found",
                    "job_id",
                    "processed",
                    "state",
                    "updated_at",
                    "window"
                ]
            );
            assert!(
                v.get("last_crawl").is_none(),
                "a live crawl has no leftover: {v}"
            );

            // a worker that has not written yet: the file still holds the last
            // crawl's last word, which is not what is happening
            s.file = Some(done(NOW - 20 * MINUTE));
            let v = s.status();
            assert_eq!(v["crawl"]["state"], "running");
            assert!(v["crawl"]["age_ms"].is_null(), "{v}");
            // none of the leftover is the present: not its job, window,
            // counters or failures
            for key in [
                "job_id",
                "window",
                "updated_at",
                "failures",
                "processed",
                "found",
            ] {
                assert!(v["crawl"][key].is_null(), "{key}: {v}");
            }
            assert!(v.get("last_crawl").is_none());

            // a mirror's skip leaves its label in the file for a moment: still
            // a crawl that runs
            s.file.as_mut().unwrap()["state"] = json!("mirror_skipped:calendar");
            assert_eq!(s.status()["crawl"]["state"], "running");

            // waiting for Mail is a state a live worker writes
            s.file.as_mut().unwrap()["state"] = json!("waiting_mail");
            assert_eq!(s.status()["crawl"]["state"], "waiting_mail");
        }

        /// A situation with nothing for a person to fix but what the test
        /// sets: a launchd daemon alive and ticking, Mail current and its
        /// backfill done, and Calendar, Reminders and Contacts synced in the
        /// last pass. Notes and Messages have no entry: they never ran.
        fn healthy(extra: Value) -> Situation {
            let mut file = passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            );
            for (key, value) in extra.as_object().expect("an object") {
                file[key] = value.clone();
            }
            let mut s = Situation::new(Some(file));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            s
        }

        /// The entry the worker writes for a mirror it was told to leave out.
        fn excluded_entry() -> Value {
            json!({ "synced": false, "reason": "excluded", "at_ms": null, "rows": null, "watermark_ms": null })
        }

        /// int-qb8863#ac4: a source the config leaves out is listed in
        /// `coverage` as `excluded`, with the rows it still holds, and never
        /// counts against `coverage.complete`: Notes excluded and never run,
        /// Messages excluded, and the index is complete. The config is the
        /// truth both ways: an excluded source reads `excluded` whatever its
        /// entry says, and an entry that reads `excluded` for a source the
        /// config no longer leaves out reads as no entry.
        #[test]
        fn an_excluded_source_reads_excluded_and_never_counts_against_complete() {
            let excluded = |sources: &[&str]| -> Vec<String> {
                sources.iter().map(|s| s.to_string()).collect()
            };
            // Nothing left out: Notes and Messages never ran, so not complete.
            let mut s = healthy(json!({}));
            let v = s.status();
            assert_eq!(v["coverage"]["complete"], false, "{v}");
            assert_eq!(v["coverage"]["notes"]["reason"], "never_crawled");

            // Both left out: complete, each listed as excluded with its rows.
            s.excluded = excluded(&["notes", "messages"]);
            s.stats = stats(&[("mail", 12), ("notes", 291)]);
            let v = s.status();
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert_eq!(
                v["coverage"]["notes"],
                json!({ "rows": 291, "synced": false, "reason": "excluded" }),
                "rows indexed before stay, and are shown"
            );
            assert_eq!(
                v["coverage"]["messages"],
                json!({ "rows": 0, "synced": false, "reason": "excluded" })
            );
            assert_eq!(v["coverage"]["calendar"]["synced"], true);
            assert!(v.get("hint").is_none(), "nothing to fix: {v}");

            // Only Notes left out: Messages, never run, still holds it back.
            s.excluded = excluded(&["notes"]);
            let v = s.status();
            assert_eq!(v["coverage"]["complete"], false, "{v}");
            assert_eq!(v["coverage"]["notes"]["reason"], "excluded");
            assert_eq!(v["coverage"]["messages"]["reason"], "never_crawled");

            // The config is the truth: an excluded source reads `excluded`
            // whatever the last pass wrote for it (an entry from before the
            // setting, synced or not), and gives no hint.
            for notes in [
                entry(true, None),
                entry(false, Some("app_not_running")),
                entry(false, Some("needs_permission")),
                excluded_entry(),
            ] {
                let mut s = healthy(json!({}));
                s.file.as_mut().unwrap()["mirrors"]["notes"] = notes.clone();
                s.file.as_mut().unwrap()["mirrors"]["messages"] =
                    entry(false, Some("full_disk_access"));
                s.excluded = excluded(&["notes", "messages"]);
                let v = s.status();
                assert_eq!(v["coverage"]["notes"]["reason"], "excluded", "{notes}");
                assert_eq!(v["coverage"]["messages"]["reason"], "excluded", "{notes}");
                assert_eq!(v["coverage"]["complete"], true, "{notes}: {v}");
                assert!(
                    v.get("hint").is_none(),
                    "an excluded source gives no hint: {v}"
                );
            }

            // The config no longer leaves Messages out, and its entry still
            // reads `excluded` from a pass before: no entry, never crawled,
            // or pending while a crawl is alive; never complete.
            let mut s = healthy(json!({}));
            s.file.as_mut().unwrap()["mirrors"]["notes"] = entry(true, None);
            s.file.as_mut().unwrap()["mirrors"]["messages"] = excluded_entry();
            let v = s.status();
            assert_eq!(
                v["coverage"]["messages"],
                json!({ "rows": 0, "synced": false, "reason": "never_crawled" })
            );
            assert_eq!(v["coverage"]["complete"], false, "{v}");
            s.alive = true;
            let v = s.status();
            assert_eq!(v["coverage"]["messages"]["reason"], "pending");
            assert_eq!(
                v["coverage"]["complete"], false,
                "a held pass does not count an entry that never synced: {v}"
            );
        }

        /// int-qb8863#ac4: the hints for a closed Notes and for Messages
        /// without Full Disk Access name the setting that leaves the source
        /// out, as one command that keeps what the config already leaves
        /// out; dec-0z2t2q's order is unchanged.
        #[test]
        fn the_notes_and_messages_hints_name_the_setting_that_leaves_them_out() {
            let mut s = healthy(json!({}));
            s.file.as_mut().unwrap()["mirrors"]["notes"] = entry(false, Some("app_not_running"));
            s.file.as_mut().unwrap()["mirrors"]["messages"] = entry(true, None);
            assert_eq!(
                s.hint(),
                "open Notes: it is not running, and bite never opens it; the next pass reads it; \
                 or leave it out with `bite config set index-exclude notes`"
            );
            s.file.as_mut().unwrap()["mirrors"]["notes"] = entry(true, None);
            s.file.as_mut().unwrap()["mirrors"]["messages"] =
                entry(false, Some("full_disk_access"));
            assert!(
                s.hint()
                    .ends_with("; or leave it out with `bite config set index-exclude messages`"),
                "{}",
                s.hint()
            );
            // Notes already left out: the command keeps it.
            s.excluded = vec!["notes".to_string()];
            assert!(
                s.hint()
                    .ends_with("`bite config set index-exclude notes,messages`"),
                "{}",
                s.hint()
            );
            // A hint about a source that cannot be left out names no setting,
            // and the order holds: a permission comes before Full Disk Access.
            s.file.as_mut().unwrap()["mirrors"]["reminders"] =
                entry(false, Some("needs_permission"));
            assert!(
                s.hint().starts_with("Reminders did not sync"),
                "{}",
                s.hint()
            );
            assert!(!s.hint().contains("index-exclude"), "{}", s.hint());
        }

        /// int-qb8863#ac4: a config.toml that cannot be read leaves every
        /// optional source out (fail closed), and the hint says so, naming
        /// no path; it comes with the crawl state's own trouble in
        /// dec-0z2t2q's order: after a permission (none can show here, as
        /// every source reads excluded) and before Mail not answering.
        #[test]
        fn an_unreadable_config_leaves_every_source_out_and_says_so() {
            let want = "config.toml cannot be read, so Calendar, Reminders, Contacts, Notes and \
                        Messages are left out until it is fixed: run `bite config get`";
            let mut s = healthy(json!({}));
            s.excluded = bite_core::config::EXCLUDABLE_SOURCES
                .iter()
                .map(|s| s.to_string())
                .collect();
            s.config_unreadable = true;
            // what the last pass wrote does not matter: every source is out
            s.file.as_mut().unwrap()["mirrors"]["notes"] = entry(false, Some("app_not_running"));
            let v = s.status();
            for source in &SOURCES[1..] {
                assert_eq!(
                    v["coverage"][*source]["reason"], "excluded",
                    "{source}: {v}"
                );
            }
            assert_eq!(v["hint"], want);
            assert!(!want.contains('/'), "no path");

            // the crawl state's own trouble comes first
            let mut first = healthy(json!({}));
            first.file = Some(json!({ "state": "unknown" }));
            first.config_unreadable = true;
            first.excluded = s.excluded.clone();
            assert!(
                first.hint().starts_with("the crawl state cannot be read"),
                "{}",
                first.hint()
            );
            // and it comes before Mail not answering, a failed crawl, and
            // the batches
            s.staged = 3;
            s.file.as_mut().unwrap()["state"] = json!("waiting_mail");
            assert_eq!(s.hint(), want);
            s.file.as_mut().unwrap()["state"] = json!("failed");
            assert_eq!(s.hint(), want);
            s.config_unreadable = false;
            assert!(
                s.hint().starts_with("the last crawl failed"),
                "{}",
                s.hint()
            );
        }

        /// int-qb8863#ac2: `coverage.mail.backfill_gaps` counts the windows
        /// the retry cap crossed (always there, 0 when none); while any
        /// exist a hint says how many and that `bite index rebuild --full`
        /// tries them again, naming no mailbox and pointing at no error list
        /// (the crawls after the crossing may be clean); `coverage.complete`
        /// stays true with gaps. A count mid-way at the edge leaves the
        /// backfill `backfill_pending`, as before.
        #[test]
        fn backfill_gaps_are_counted_in_coverage_and_said_in_a_hint() {
            let horizon = NOW - MINUTE - MAIL_HORIZON_MS;
            let gaps = |n: u64| -> Value {
                json!((0..n)
                    .map(|i| json!({ "from_ms": horizon + i * 10 * DAY, "to_ms": horizon + (i + 1) * 10 * DAY }))
                    .collect::<Vec<_>>())
            };
            let all_synced = |s: &mut Situation| {
                let mirrors = &mut s.file.as_mut().unwrap()["mirrors"];
                mirrors["notes"] = entry(true, None);
                mirrors["messages"] = entry(true, None);
            };
            // None: 0, no hint, complete.
            let mut s = healthy(json!({ "backfill_edge_ms": horizon, "backfill_complete": true }));
            all_synced(&mut s);
            let v = s.status();
            assert_eq!(v["coverage"]["mail"]["backfill_gaps"], 0);
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert!(v.get("hint").is_none(), "{v}");

            for (n, want) in [
                (
                    1,
                    "1 window of older Mail was crossed because a mailbox could not be read \
                     while it was crawled: that mail is not indexed; `bite index rebuild --full` \
                     tries it again",
                ),
                (
                    3,
                    "3 windows of older Mail were crossed because a mailbox could not be read \
                     while they were crawled: that mail is not indexed; `bite index rebuild \
                     --full` tries them again",
                ),
            ] {
                let mut s = healthy(json!({
                    "backfill_edge_ms": horizon,
                    "backfill_complete": true,
                    "backfill_gaps": gaps(n),
                }));
                all_synced(&mut s);
                let v = s.status();
                assert_eq!(v["coverage"]["mail"]["backfill_gaps"], n, "{v}");
                assert_eq!(v["coverage"]["mail"]["synced"], true, "{v}");
                assert_eq!(
                    v["coverage"]["complete"], true,
                    "gaps keep it complete: {v}"
                );
                assert_eq!(v["hint"], want);
                assert!(!want.contains("last_errors"), "{want}");

                // Last in dec-0z2t2q's order: staged and quarantined
                // batches come first, and the gaps once they are gone.
                s.staged = 2;
                assert_eq!(
                    s.hint(),
                    "2 staged batches go into the index at the indexer's next tick"
                );
                s.staged = 0;
                s.quarantined = 1;
                assert_eq!(
                    s.hint(),
                    "1 quarantined batches need inspection (batches/quarantine/)"
                );
                s.quarantined = 0;
                assert_eq!(s.hint(), want);

                // After every actionable hint: a permission comes first.
                s.file.as_mut().unwrap()["mirrors"]["reminders"] =
                    entry(false, Some("needs_permission"));
                assert!(
                    s.hint().starts_with("Reminders did not sync"),
                    "{}",
                    s.hint()
                );
            }

            // A pending backfill with the cap counting at the edge reads
            // `backfill_pending`, and its hint comes first and says the count.
            let edge = NOW - 100 * DAY;
            for (count, words) in [(1, "on 1 crawl in a row"), (2, "on 2 crawls in a row")] {
                let mut s = healthy(json!({
                    "backfill_edge_ms": edge,
                    "backfill_complete": false,
                    "backfill_skip_count": count,
                    "backfill_skip_edge_ms": edge,
                    "backfill_gaps": gaps(1),
                }));
                all_synced(&mut s);
                let v = s.status();
                assert_eq!(v["coverage"]["mail"]["reason"], "backfill_pending", "{v}");
                assert_eq!(v["coverage"]["complete"], false);
                let hint = s.hint();
                assert!(
                    hint.starts_with("the index is catching up on older Mail"),
                    "{hint}"
                );
                assert!(hint.contains(words), "{hint}");
                assert!(
                    hint.contains("at 3 it is crossed and recorded as a gap"),
                    "{hint}"
                );
            }
            // A count left at another edge says nothing of the window now.
            let mut s = healthy(json!({
                "backfill_edge_ms": edge,
                "backfill_complete": false,
                "backfill_skip_count": 2,
                "backfill_skip_edge_ms": edge + DAY,
            }));
            all_synced(&mut s);
            assert!(!s.hint().contains("in a row"), "{}", s.hint());
        }

        /// int-6e1r07#ac2: `coverage` lists mail, calendar, reminders,
        /// contacts, notes and messages, each with its rows, whether it is
        /// synced and, when it is not, the reason.
        #[test]
        fn status_json_lists_every_source_with_its_rows_whether_synced_and_why_not() {
            let mut s = Situation::new(Some(json!({
                "state": "done", "job_id": "crawl-2", "updated_at": rfc3339(NOW - MINUTE),
                "failures": 0, "mail_completed_at": NOW - MINUTE,
                "mirrors": record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("needs_permission"))),
                    ("contacts", entry(false, Some("pending"))),
                ]),
            })));
            s.stats = stats(&[("mail", 12), ("calendar", 812)]);
            s.stats.mail_oldest_updated_ms = Some((NOW - 200 * DAY) as i64);
            s.stats.mail_newest_updated_ms = Some((NOW - 2 * MINUTE) as i64);
            let v = s.status();
            let coverage = &v["coverage"];
            assert_eq!(
                sorted_keys(coverage),
                [
                    "calendar",
                    "complete",
                    "contacts",
                    "mail",
                    "messages",
                    "notes",
                    "reminders"
                ]
            );
            assert_eq!(
                sorted_keys(&coverage["calendar"]),
                ["reason", "rows", "synced"]
            );
            assert_eq!(
                coverage["calendar"],
                json!({ "rows": 812, "synced": true, "reason": null })
            );
            assert_eq!(
                coverage["reminders"],
                json!({ "rows": 0, "synced": false, "reason": "needs_permission" })
            );
            // the `pending` entry of a dead pass: it ended before the mirror
            assert_eq!(coverage["contacts"]["reason"], "not_reached");
            // Notes and Messages have no mirror yet, so no entry: never crawled
            for source in ["notes", "messages"] {
                assert_eq!(
                    coverage[source],
                    json!({ "rows": 0, "synced": false, "reason": "never_crawled" }),
                    "{source}"
                );
            }
            // Mail beside: current, with its watermark, its span and the horizon
            let mail = &coverage["mail"];
            assert_eq!(
                sorted_keys(mail),
                [
                    "backfill_complete",
                    "backfill_edge_ms",
                    "backfill_gaps",
                    "horizon_ms",
                    "newest_ms",
                    "oldest_ms",
                    "reason",
                    "rows",
                    "source",
                    "source_reason",
                    "synced",
                    "watermark_age_ms",
                    "watermark_ms"
                ]
            );
            assert_eq!(mail["rows"], 12);
            assert_eq!(mail["synced"], true);
            assert_eq!(mail["watermark_ms"], NOW - MINUTE);
            assert_eq!(mail["watermark_age_ms"], MINUTE);
            assert_eq!(mail["newest_ms"], NOW - 2 * MINUTE);
            assert_eq!(mail["oldest_ms"], NOW - 200 * DAY);
            assert_eq!(mail["horizon_ms"], NOW - MAIL_HORIZON_MS);
            assert_eq!(MAIL_HORIZON_MS, 365 * DAY);

            // `pending` while a crawl is alive: the pass has not reached the mirror yet
            s.alive = true;
            assert_eq!(s.status()["coverage"]["contacts"]["reason"], "pending");

            // a state file from before the record, or one a bulk job wrote: no
            // entry, so never crawled as far as the status can tell
            s.alive = false;
            s.file = Some(passed(MINUTE, None));
            let coverage = &s.status()["coverage"];
            assert_eq!(coverage["calendar"]["reason"], "never_crawled");
            assert_eq!(coverage["calendar"]["synced"], false);

            // a reason this build does not know reaches the reader as written
            s.file = Some(passed(
                MINUTE,
                Some(record(&[("notes", entry(false, Some("full_disk_access")))])),
            ));
            assert_eq!(
                s.status()["coverage"]["notes"]["reason"],
                "full_disk_access"
            );

            // an entry that is not one: never crawled, not a crash
            s.file = Some(passed(MINUTE, Some(json!({ "calendar": "synced" }))));
            let coverage = &s.status()["coverage"];
            assert_eq!(coverage["calendar"]["reason"], "never_crawled");
            assert_eq!(coverage["calendar"]["synced"], false);
        }

        /// int-zaz9hs#ac3: a Notes or Messages mirror that could not read
        /// its source names its reason in `coverage`, every reason the two
        /// mirrors write passes through as written, and the other sources
        /// of the same pass still read synced with their rows. A synced
        /// mirror with rows reads `synced: true`.
        #[test]
        fn notes_and_messages_name_their_reason_and_the_other_sources_still_sync() {
            let mut s = Situation::new(None);
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            s.stats = stats(&[
                ("mail", 12),
                ("calendar", 812),
                ("reminders", 37),
                ("contacts", 402),
                ("notes", 9),
                ("messages", 1_204),
            ]);
            for reason in [
                "needs_permission",
                "full_disk_access",
                "app_not_running",
                "read_failed",
                "timeout",
                "write_failed",
            ] {
                for (failed, other) in [("notes", "messages"), ("messages", "notes")] {
                    s.file = Some(passed(
                        MINUTE,
                        Some(record(&[
                            ("calendar", entry(true, None)),
                            ("reminders", entry(true, None)),
                            ("contacts", entry(true, None)),
                            (failed, entry(false, Some(reason))),
                            (other, entry(true, None)),
                        ])),
                    ));
                    let v = s.status();
                    let coverage = &v["coverage"];
                    let rows = if failed == "notes" { 9 } else { 1_204 };
                    assert_eq!(
                        coverage[failed],
                        json!({ "rows": rows, "synced": false, "reason": reason }),
                        "{failed} {reason}"
                    );
                    let rows = if other == "notes" { 9 } else { 1_204 };
                    assert_eq!(
                        coverage[other],
                        json!({ "rows": rows, "synced": true, "reason": null }),
                        "{other} beside {failed} {reason}"
                    );
                    for source in ["calendar", "reminders", "contacts"] {
                        assert_eq!(coverage[source]["synced"], true, "{source}");
                    }
                    assert_eq!(coverage["mail"]["synced"], true);
                    assert_eq!(coverage["complete"], false, "{failed} {reason}");
                    // A reason a person can act on is named in the hint; a
                    // batch that could not be written fails the job, whose
                    // own line says so.
                    if reason != "write_failed" {
                        assert!(
                            v["hint"]
                                .as_str()
                                .is_some_and(|hint| hint.contains(app_name(failed))),
                            "{failed} {reason}: {v}"
                        );
                    }
                }
            }
            // Both synced: complete, with their rows.
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                    ("notes", entry(true, None)),
                    ("messages", entry(true, None)),
                ])),
            ));
            let v = s.status();
            assert_eq!(
                v["coverage"]["messages"],
                json!({ "rows": 1_204, "synced": true, "reason": null })
            );
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert_eq!(
                v["per_app"],
                json!([
                    { "app": "mail", "rows": 12 },
                    { "app": "calendar", "rows": 812 },
                    { "app": "reminders", "rows": 37 },
                    { "app": "contacts", "rows": 402 },
                    { "app": "notes", "rows": 9 },
                    { "app": "messages", "rows": 1_204 },
                ])
            );
        }

        /// int-6e1r07#ac3: `coverage.complete` is true only when every source
        /// is synced and the Mail watermark is within the refresh interval of
        /// now.
        #[test]
        fn coverage_complete_only_when_every_source_is_synced_and_mail_is_current() {
            let five = record(&[
                ("calendar", entry(true, None)),
                ("reminders", entry(true, None)),
                ("contacts", entry(true, None)),
                ("notes", entry(true, None)),
                ("messages", entry(true, None)),
            ]);
            let complete = |age_ms: u64, mirrors: Option<Value>, alive: bool| {
                let mut s = Situation::new(Some(passed(age_ms, mirrors)));
                s.alive = alive;
                s.status()["coverage"]["complete"].clone()
            };
            // every source synced a minute ago
            assert_eq!(complete(MINUTE, Some(five.clone()), false), true);
            // the watermark a refresh interval old: no longer current
            assert_eq!(
                complete(crate::daemon::CRAWL_DUE_MS, Some(five.clone()), false),
                false
            );
            assert_eq!(
                complete(crate::daemon::CRAWL_DUE_MS - 1, Some(five.clone()), false),
                true
            );
            // a state that left no watermark: never crawled, as far as Mail
            // is concerned (a bulk job's terminal state, or a filtered crawl)
            let mut no_watermark = done(NOW - MINUTE);
            no_watermark
                .as_object_mut()
                .unwrap()
                .remove("mail_completed_at");
            let mut s = Situation::new(Some(no_watermark));
            let coverage = &s.status()["coverage"];
            assert_eq!(coverage["mail"]["reason"], "never_crawled");
            assert_eq!(coverage["mail"]["synced"], false);
            assert_eq!(coverage["complete"], false);
            s.file.as_mut().unwrap()["mirrors"] = five.clone();
            assert_eq!(s.status()["coverage"]["complete"], false);
            // one mirror short: Notes and Messages have no mirror yet
            let three = record(&[
                ("calendar", entry(true, None)),
                ("reminders", entry(true, None)),
                ("contacts", entry(true, None)),
            ]);
            assert_eq!(complete(MINUTE, Some(three.clone()), false), false);
            // one mirror refused
            let refused = record(&[
                ("calendar", entry(true, None)),
                ("reminders", entry(true, None)),
                ("contacts", entry(false, Some("needs_permission"))),
                ("notes", entry(true, None)),
                ("messages", entry(true, None)),
            ]);
            assert_eq!(complete(MINUTE, Some(refused), false), false);
            // no record at all
            assert_eq!(complete(MINUTE, None, false), false);
            // Mail not answering
            let mut s = Situation::new(Some(json!({
            "state": "waiting_mail", "job_id": "crawl-3", "failures": 0,
                "updated_at": rfc3339(NOW - MINUTE),
            })));
            let coverage = &s.status()["coverage"];
            assert_eq!(coverage["complete"], false);
            assert_eq!(coverage["mail"]["synced"], false);
            assert_eq!(coverage["mail"]["reason"], "waiting_mail");
            // a bulk job's failed state says nothing about crawls
            s.file.as_mut().unwrap()["state"] = json!("failed");
            s.file.as_mut().unwrap()["job_id"] = json!("bulk-9");
            assert_eq!(s.status()["coverage"]["mail"]["reason"], "never_crawled");
        }

        /// int-6e1r07#ac4: `indexer` reports `not_installed`, or the daemon
        /// with `alive`, its state, the last tick and the next action with its
        /// time. One shape in every case.
        /// int-02pcn1#ac2: with no crawl start recorded (no heartbeat, or one
        /// whose `crawl_started_ms` is null), the 34 failures (or 5) an
        /// older bite left in the crawl state do not make `indexer.state`
        /// read `backoff`, and `indexer.next` names the crawl the next tick
        /// starts, through the same `failures_for_gating` the tick uses.
        /// Once a heartbeat records a start the ladder applies as before.
        #[test]
        fn a_first_try_is_not_reported_as_backoff() {
            let mut s = Situation::new(None);
            s.agent = agent(State::Running, true, 4242);
            let mut beat = beat(NOW - MINUTE, true);
            assert_eq!(beat.crawl_started_ms, None);
            s.beat = Some(beat.clone());
            for failures in [34, 5] {
                s.file = Some(json!({
                    "state": "failed", "job_id": "crawl-4", "failures": failures,
                    "window": "attempt 1440/1440 — gave up",
                    "updated_at": rfc3339(NOW - 60 * MINUTE),
                }));
                let status = s.status();
                let indexer = &status["indexer"];
                assert_eq!(indexer["state"], "idle", "{failures}: {status}");
                assert_eq!(
                    indexer["next"],
                    json!({ "action": "crawl", "at_ms": NOW, "in_ms": 0, "held_by": null }),
                    "{failures}"
                );
                assert!(
                    !s.hint().contains("crawls in a row failed"),
                    "{failures}: {}",
                    s.hint()
                );
            }
            // the spacing still holds a first try: a crawl state written a
            // minute ago
            s.file.as_mut().unwrap()["failures"] = json!(34);
            s.file.as_mut().unwrap()["updated_at"] = json!(rfc3339(NOW - MINUTE));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "idle");
            assert_eq!(indexer["next"]["held_by"], "spacing");
            assert_eq!(indexer["next"]["at_ms"], NOW + 14 * MINUTE);

            // after the first start, the ladder: 34 failures wait a day from
            // the last one
            s.file.as_mut().unwrap()["updated_at"] = json!(rfc3339(NOW - 60 * MINUTE));
            beat.crawl_started_ms = Some(NOW - 2 * 60 * MINUTE);
            s.beat = Some(beat.clone());
            let status = s.status();
            let indexer = &status["indexer"];
            assert_eq!(indexer["state"], "backoff", "{status}");
            assert_eq!(
                indexer["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW - 60 * MINUTE + 24 * 60 * MINUTE,
                    "in_ms": 23 * 60 * MINUTE,
                    "held_by": "backoff",
                })
            );
            // no heartbeat at all (or one that could not be read) is a
            // first try too
            s.beat = None;
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "idle", "{indexer}");
        }

        #[test]
        fn indexer_reports_the_login_item_the_daemon_and_what_comes_next() {
            const KEYS: [&str; 13] = [
                "action",
                "age_ms",
                "alive",
                "by_hand",
                "crawl_started_ms",
                "detail",
                "installed",
                "last_tick_ms",
                "next",
                "pid",
                "silent_failures",
                "state",
                "version",
            ];
            let mut s = Situation::new(None);

            // never a daemon: every key there, nothing known, nothing scheduled
            let indexer = s.status()["indexer"].clone();
            assert_eq!(sorted_keys(&indexer), KEYS);
            for key in [
                "action",
                "age_ms",
                "crawl_started_ms",
                "detail",
                "last_tick_ms",
                "pid",
                "silent_failures",
                "version",
            ] {
                assert!(indexer[key].is_null(), "{key} before any tick: {indexer}");
            }
            assert_eq!(indexer["state"], "not_installed");
            assert_eq!(indexer["installed"], false);
            assert_eq!(indexer["alive"], false);
            assert_eq!(indexer["by_hand"], false);
            assert_eq!(indexer["next"], wait());

            // where there is no launchd at all
            s.agent = agent(State::Unavailable, false, 0);
            assert_eq!(s.status()["indexer"]["state"], "unavailable");

            // registered a moment ago, and registered with no daemon
            s.agent = agent(State::Starting, false, 0);
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "starting");
            assert_eq!(indexer["installed"], true);
            assert_eq!(indexer["next"], wait());
            s.agent = agent(State::NotRunning, false, 0);
            assert_eq!(s.status()["indexer"]["state"], "not_running");

            // the daemon launchd started, with nothing to do until the spacing
            // lets a crawl start
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - 30_000, true));
            s.file = Some(done(NOW - 5 * MINUTE));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(sorted_keys(&indexer), KEYS);
            assert_eq!(indexer["state"], "idle");
            assert_eq!(indexer["installed"], true);
            assert_eq!(indexer["alive"], true);
            assert_eq!(indexer["by_hand"], false);
            assert_eq!(indexer["last_tick_ms"], NOW - 30_000);
            assert_eq!(indexer["age_ms"], 30_000);
            assert_eq!(indexer["pid"], 4242);
            assert_eq!(indexer["version"], "0.6.0");
            assert_eq!(indexer["action"], "none");
            assert_eq!(
                indexer["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + 10 * MINUTE,
                    "in_ms": 10 * MINUTE,
                    "held_by": "spacing",
                })
            );

            // due now
            s.file = Some(done(NOW - 20 * MINUTE));
            s.beat = Some(beat(NOW - MINUTE, true));
            assert_eq!(
                s.status()["indexer"]["next"],
                json!({ "action": "crawl", "at_ms": NOW, "in_ms": 0, "held_by": null })
            );
            // held by its own last start
            s.beat.as_mut().unwrap().crawl_started_ms = Some(NOW - 4 * MINUTE);
            assert_eq!(
                s.status()["indexer"]["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + 11 * MINUTE,
                    "in_ms": 11 * MINUTE,
                    "held_by": "own_start",
                })
            );
            // held by the watermark: the state is older than an interval, the
            // last completed crawl is not
            s.beat = Some(beat(NOW - MINUTE, true));
            let mut file = done(NOW - 20 * MINUTE);
            file["mail_completed_at"] = json!(NOW - 3 * MINUTE);
            s.file = Some(file);
            assert_eq!(
                s.status()["indexer"]["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + 12 * MINUTE,
                    "in_ms": 12 * MINUTE,
                    "held_by": "watermark",
                })
            );

            // watching a live crawl
            s.file = Some(done(NOW - 20 * MINUTE));
            s.alive = true;
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "running");
            assert_eq!(indexer["next"]["action"], "watch");

            // crawls keep failing: each try waits longer, once a daemon has
            // started one here (before that, see
            // `a_first_try_is_not_reported_as_backoff`)
            s.alive = false;
            s.beat.as_mut().unwrap().crawl_started_ms = Some(NOW - 60 * MINUTE);
            s.file = Some(json!({
                "state": "failed", "job_id": "crawl-4", "failures": 6, "window": "boom",
                "updated_at": rfc3339(NOW - 10 * MINUTE),
            }));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "backoff");
            assert_eq!(
                indexer["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + 20 * MINUTE,
                    "in_ms": 20 * MINUTE,
                    "held_by": "backoff",
                }),
                "the interval doubled once, counted from the failure"
            );
            // a cancel is never held for the backoff
            s.file.as_mut().unwrap()["state"] = json!("cancelled");
            assert_eq!(s.status()["indexer"]["state"], "idle");

            // blocked: the crawl state cannot be read, and no crawl starts
            s.file = Some(json!({ "state": "unknown" }));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "blocked");
            assert_eq!(indexer["next"], wait());
            // blocked: the state the permissions part writes
            s.file = Some(json!({ "state": "blocked", "updated_at": rfc3339(NOW - 60 * MINUTE) }));
            assert_eq!(s.status()["indexer"]["state"], "blocked");
            // blocked: a dead crawl left waiting for Mail. The daemon still
            // starts one when the spacing lets it, which `next` reports.
            s.file = Some(json!({
                "state": "waiting_mail", "job_id": "crawl-5", "failures": 0,
                "window": "attempt 3/1440 — Mail is not running",
                "updated_at": rfc3339(NOW - 20 * MINUTE),
            }));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "blocked");
            assert_eq!(indexer["next"]["action"], "crawl");
            assert_eq!(indexer["next"]["at_ms"], NOW);
            // a crawler alive and waiting is a wait, not a block
            s.alive = true;
            assert_eq!(s.status()["indexer"]["state"], "running");
            // blocked: the last tick could not do what it decided
            s.alive = false;
            s.file = Some(done(NOW - 5 * MINUTE));
            s.beat = Some(beat(NOW - MINUTE, true));
            s.beat.as_mut().unwrap().detail = json!({ "error": "bite-crawl binary not installed — run `bite install-helper --force`" });
            assert_eq!(s.status()["indexer"]["state"], "blocked");

            // silent failures count with the state's own
            s.beat = Some(beat(NOW - MINUTE, true));
            s.beat.as_mut().unwrap().silent_failures = 6;
            s.beat.as_mut().unwrap().crawl_started_ms = Some(NOW - 2 * MINUTE);
            assert_eq!(s.status()["indexer"]["state"], "backoff");

            // by hand: the daemon that is alive was not started by launchd
            s.beat = Some(beat(NOW - MINUTE, false));
            s.file = Some(done(NOW - 5 * MINUTE));
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["by_hand"], true);
            assert_eq!(indexer["state"], "idle");
            assert_eq!(indexer["next"]["held_by"], "spacing");
            // under no login item at all: still not installed, and still read
            s.agent = agent(State::NotInstalled, true, 4242);
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["state"], "not_installed");
            assert_eq!(indexer["installed"], false);
            assert_eq!(indexer["alive"], true);
            assert_eq!(indexer["by_hand"], true);
            assert_eq!(indexer["next"]["action"], "crawl");
            // a daemon that died leaves by_hand behind with alive
            s.agent = agent(State::NotInstalled, false, 0);
            let indexer = s.status()["indexer"].clone();
            assert_eq!(indexer["alive"], false);
            assert_eq!(indexer["by_hand"], false);
            assert_eq!(
                indexer["pid"], 4242,
                "the last tick's pid is history, and stays"
            );
            assert_eq!(indexer["next"], wait());
        }

        /// int-6e1r07#ac5: `hint` is present whenever a person is needed or a
        /// wait needs explaining, and names the exact command. First match
        /// wins, in a fixed order.
        #[test]
        fn hint_names_the_first_thing_a_person_can_fix_in_a_fixed_order() {
            let mut s = Situation::new(None);
            const INSTALL: &str = "run `bite daemon install`";
            const STOP_OR_UNINSTALL: &str = "stop it, or run `bite daemon uninstall`";
            const LAUNCHCTL: &str =
                "`launchctl print gui/501/dev.ktesio.bite.indexer` says why; then `bite daemon uninstall` and `bite daemon install`";
            const DOCTOR: &str = "`bite doctor --fix`";
            const REBUILD: &str = "`bite index rebuild --full`";

            // 1. no login item: install it
            assert_eq!(s.hint(), format!("the indexer is not installed, so the index is refreshed only when a client reads mail: {INSTALL}"));
            // ... and a daemon someone runs by hand goes first, or launchd's
            // copy gives way to it every few seconds
            s.beat = Some(beat(NOW - MINUTE, false));
            s.agent = agent(State::NotInstalled, true, 4242);
            assert!(
                s.hint().contains("started by hand (pid 4242): stop it"),
                "{}",
                s.hint()
            );
            assert!(s.hint().contains(INSTALL), "{}", s.hint());

            // 2. registered, with the daemon that is alive run by hand
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, false));
            assert!(s.hint().contains(STOP_OR_UNINSTALL), "{}", s.hint());

            // 3. registered and not running
            s.agent = agent(State::NotRunning, false, 0);
            s.beat = None;
            assert_eq!(
                s.hint(),
                format!("the indexer is registered and nothing is running it: {LAUNCHCTL}")
            );
            // registered a moment ago is no problem yet
            s.agent = agent(State::Starting, false, 0);
            assert_eq!(s.hint(), "");

            // a daemon launchd started, with everything else in order
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            ));

            // 3b. the store was rebuilt: every hint a person can act on
            // comes first, so a refused permission is not hidden behind it
            let kept_as = format!("index.lance.corrupt-{}", NOW - DAY);
            s.rebuilt = Some(Rebuilt {
                at_ms: NOW - DAY,
                kept_as: Some(kept_as.clone()),
                kept: vec![kept_as.clone()],
            });
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("needs_permission"))),
                    ("contacts", entry(true, None)),
                ])),
            ));
            assert!(
                s.hint()
                    .starts_with("Reminders did not sync in the last pass"),
                "{}",
                s.hint()
            );
            // ... and with nothing to act on, while the index is not complete
            // again, it is said by the name the store was kept as, no path
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            ));
            assert_eq!(s.status()["coverage"]["complete"], false);
            assert_eq!(
                s.hint(),
                format!(
                    "the index was rebuilt from scratch after it could not be opened, and the old one is kept as `{kept_as}` in the data dir, safe to delete when it is not needed"
                )
            );
            // a record whose name is not one of ours (`rebuilt_now` reads
            // only `index.lance.corrupt-<digits>`) names none
            assert!(!is_corrupt_store_name(
                "/Users/someone/index.lance.corrupt-1"
            ));
            assert!(!is_corrupt_store_name("index.lance.corrupt-"));
            assert!(!is_corrupt_store_name("index.lance.corrupt-12a"));
            s.rebuilt.as_mut().unwrap().kept_as = None;
            assert!(
                s.hint().contains("kept as `index.lance.corrupt-<ms>`"),
                "{}",
                s.hint()
            );
            // past a week it is still said while the index is not complete
            s.rebuilt.as_mut().unwrap().at_ms = NOW - 8 * DAY;
            assert!(
                s.hint().starts_with("the index was rebuilt"),
                "{}",
                s.hint()
            );
            assert_eq!(s.status()["rebuilt"]["age_ms"], 8 * DAY);
            // once the index is complete again there is nothing to say, and
            // `rebuilt` stays for 30 days
            s.file = Some(passed(MINUTE, Some(five_synced())));
            let v = s.status();
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert!(v.get("hint").is_none(), "{v}");
            assert_eq!(v["rebuilt"]["age_ms"], 8 * DAY);
            // and is gone after them, or when a wrong clock wrote it
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            ));
            s.rebuilt.as_mut().unwrap().at_ms = NOW - 31 * DAY;
            assert!(s.status().get("rebuilt").is_none());
            assert!(
                !s.hint().starts_with("the index was rebuilt"),
                "{}",
                s.hint()
            );
            s.rebuilt.as_mut().unwrap().at_ms = NOW + DAY;
            assert!(s.status().get("rebuilt").is_none());
            assert!(
                !s.hint().starts_with("the index was rebuilt"),
                "{}",
                s.hint()
            );
            s.rebuilt = None;

            // 4. a mirror was refused access: doctor opens the pane to grant it
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("needs_permission"))),
                    ("contacts", entry(false, Some("needs_permission"))),
                    ("messages", entry(false, Some("full_disk_access"))),
                ])),
            ));
            let hint = s.hint();
            assert!(
                hint.starts_with(
                    "Reminders, Contacts did not sync in the last pass: access was refused"
                ),
                "a permission comes before Full Disk Access: {hint}"
            );
            assert!(hint.contains(DOCTOR), "{hint}");
            // ... one that needs Full Disk Access, which nothing can ask for:
            // the person adds the indexer's program by hand
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("notes", entry(false, Some("app_not_running"))),
                    ("messages", entry(false, Some("full_disk_access"))),
                ])),
            ));
            assert_eq!(
                s.hint(),
                "Messages needs Full Disk Access, which nothing can ask for: add the `bite` \
                 that `bite daemon status` names under `program` (the crawl worker runs \
                 under it) in System Settings > Privacy & Security > Full Disk Access, a \
                 pane `bite doctor --fix` opens; or leave it out with `bite config set \
                 index-exclude messages`"
            );
            // The hint names the program by the command that prints it; the
            // path itself never reaches a client (dec-8rh1vh).
            assert!(!s.hint().contains("/Users"), "{}", s.hint());
            assert!(
                !s.status().to_string().contains(".cargo/bin/bite"),
                "the program is not repeated in `bite index status`"
            );
            // ... one that did not answer in time
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(false, Some("timeout"))),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            ));
            assert!(
                s.hint().starts_with("Calendar did not answer in time"),
                "{}",
                s.hint()
            );
            assert!(s.hint().contains(DOCTOR), "{}", s.hint());
            // ... one whose app is not running, which bite never opens
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("notes", entry(false, Some("app_not_running"))),
                    ("contacts", entry(true, None)),
                ])),
            ));
            assert_eq!(
                s.hint(),
                "open Notes: it is not running, and bite never opens it; the next pass reads it; \
                 or leave it out with `bite config set index-exclude notes`"
            );
            // ... one whose read failed, which used to pass as an empty list
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("read_failed"))),
                    ("contacts", entry(true, None)),
                ])),
            ));
            let hint = s.hint();
            assert!(
                hint.starts_with("Reminders did not sync in the last pass: access was refused or the read failed"),
                "{hint}"
            );
            assert!(hint.contains(DOCTOR), "{hint}");

            // 5. the crawl state cannot be read: the indexer moves it aside
            // itself, and the person's step is for when it cannot
            s.file = Some(json!({ "state": "unknown" }));
            let hint = s.hint();
            assert!(
                hint.starts_with(
                    "the crawl state cannot be read: the indexer moves `crawl-state.json` aside by itself once it has stayed unreadable for 15 minutes, then crawls from scratch"
                ),
                "{hint}"
            );
            assert!(
                hint.contains(
                    "the data dir is not writable: move `crawl-state.json` out of the data dir"
                ),
                "{hint}"
            );
            assert!(hint.contains(REBUILD), "{hint}");
            assert!(!hint.contains("Library"), "no local path in a hint: {hint}");

            // 6. Mail is not answering, with the crawl alive or dead
            s.file = Some(json!({
                "state": "waiting_mail", "job_id": "crawl-5", "failures": 0,
                "updated_at": rfc3339(NOW - MINUTE),
            }));
            s.alive = true;
            assert!(
                s.hint()
                    .starts_with("Mail is open and allowed but not answering the crawler"),
                "{}",
                s.hint()
            );
            s.alive = false;
            assert!(
                s.hint()
                    .starts_with("Mail is open and allowed but not answering the crawler"),
                "{}",
                s.hint()
            );
            s.file.as_mut().unwrap()["state"] = json!("running");
            assert!(
                s.hint().is_empty(),
                "a dead crawl that was running is no problem: {}",
                s.hint()
            );

            // 7. the last tick failed
            s.file = Some(done(NOW - 5 * MINUTE));
            s.beat.as_mut().unwrap().detail =
                json!({ "error": "cannot spawn crawler: permission denied" });
            assert_eq!(
                s.hint(),
                "the indexer's last tick could not do what it decided: cannot spawn crawler: permission denied"
            );

            // 8. the last crawl failed
            s.beat = Some(beat(NOW - MINUTE, true));
            s.file = Some(json!({
                "state": "failed", "job_id": "crawl-4", "failures": 2, "window": "mailbox walk failed",
                "updated_at": rfc3339(NOW - MINUTE),
            }));
            assert_eq!(
                s.hint(),
                format!("the last crawl failed (mailbox walk failed): {REBUILD} starts one now")
            );
            // a bulk job that failed is no crawl failure, and no problem of the index
            s.file.as_mut().unwrap()["job_id"] = json!("bulk-9");
            assert!(s.hint().is_empty(), "{}", s.hint());
            s.file.as_mut().unwrap()["job_id"] = json!("crawl-4");
            // a window a screen cannot hold is cut
            s.file.as_mut().unwrap()["window"] = json!("x".repeat(400));
            let hint = s.hint();
            assert!(hint.contains(&format!("({}…)", "x".repeat(159))), "{hint}");

            // 9. crawls keep failing
            s.file = Some(json!({
                "state": "failed", "job_id": "crawl-4", "failures": 6, "window": "mailbox walk failed",
                "updated_at": rfc3339(NOW - MINUTE),
            }));
            assert!(
                s.hint().starts_with("the last crawl failed"),
                "a failure a person can read comes first: {}",
                s.hint()
            );
            s.file.as_mut().unwrap()["state"] = json!("done");
            s.file.as_mut().unwrap()["failures"] = json!(0);
            s.beat.as_mut().unwrap().silent_failures = 6;
            let hint = s.hint();
            assert!(
                hint.starts_with("6 crawls in a row failed, so the indexer waits longer"),
                "{hint}"
            );
            assert!(hint.contains(REBUILD), "{hint}");

            // 10. batches that wait
            s.beat = Some(beat(NOW - MINUTE, true));
            s.file = Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                ])),
            ));
            s.staged = 3;
            assert_eq!(
                s.hint(),
                "3 staged batches go into the index at the indexer's next tick"
            );
            s.quarantined = 2;
            assert_eq!(
                s.hint(),
                "3 staged batches go into the index at the indexer's next tick; 2 quarantined batches need inspection (batches/quarantine/)"
            );
            s.staged = 0;
            assert_eq!(
                s.hint(),
                "2 quarantined batches need inspection (batches/quarantine/)"
            );
            // with no daemon, the next index call does it
            s.quarantined = 0;
            s.agent = agent(State::NotInstalled, false, 0);
            s.staged = 3;
            assert_eq!(s.hint(), "the indexer is not installed, so the index is refreshed only when a client reads mail: run `bite daemon install`");

            // the order holds: the indexer outranks a source, a source outranks a crawl
            s.agent = agent(State::NotRunning, false, 0);
            s.file = Some(passed(
                MINUTE,
                Some(record(&[("calendar", entry(false, Some("timeout")))])),
            ));
            s.file.as_mut().unwrap()["state"] = json!("failed");
            assert!(s.hint().contains(LAUNCHCTL), "{}", s.hint());
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            s.staged = 0;
            assert!(
                s.hint().starts_with("Calendar did not answer in time"),
                "{}",
                s.hint()
            );
        }

        /// int-6e1r07#ac5: `hint` is absent when the index is complete and
        /// current, and whenever nobody is needed and no wait needs
        /// explaining.
        #[test]
        fn hint_is_absent_when_complete_and_current() {
            let mut s = Situation::new(Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(true, None)),
                    ("contacts", entry(true, None)),
                    ("notes", entry(true, None)),
                    ("messages", entry(true, None)),
                ])),
            )));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            let v = s.status();
            assert_eq!(v["coverage"]["complete"], true);
            assert!(v.get("hint").is_none(), "{v}");

            // a first crawl still to come, which the daemon is about to start:
            // nobody is needed
            s.file = None;
            assert!(s.status().get("hint").is_none(), "{}", s.status());
            // a live crawl: the present says it under `crawl`
            s.file = Some(
                json!({ "state": "running", "job_id": "crawl-7", "updated_at": rfc3339(NOW) }),
            );
            s.alive = true;
            assert!(s.status().get("hint").is_none(), "{}", s.status());
            // a cancelled crawl holds for an interval, which `next` reports
            s.alive = false;
            s.file.as_mut().unwrap()["state"] = json!("cancelled");
            let v = s.status();
            assert!(v.get("hint").is_none(), "{v}");
            assert_eq!(v["indexer"]["next"]["held_by"], "spacing");
            // where there is no launchd there is nothing to install
            s.agent = agent(State::Unavailable, false, 0);
            s.beat = None;
            s.file = None;
            assert!(s.status().get("hint").is_none(), "{}", s.status());
        }

        /// int-gmrvvh#ac3: an install of the crawl worker that failed is in
        /// the heartbeat and shown in status: the indexer reads `blocked`,
        /// the hint names `bite install-helper` (after a daemon run by hand,
        /// before what a source is missing), and no crawl is scheduled. An
        /// install that is running is a wait, not a block.
        #[test]
        fn a_failed_install_of_the_worker_blocks_and_names_install_helper() {
            let mut s = Situation::new(Some(done(NOW - 20 * MINUTE)));
            s.agent = agent(State::Running, true, 4242);
            let mut failed = beat(NOW - MINUTE, true);
            failed.detail = json!({ "install": "failed" });
            failed.install_failures = 1;
            failed.install_last_ms = Some(NOW - MINUTE);
            s.beat = Some(failed);
            let v = s.status();
            assert_eq!(v["indexer"]["state"], "blocked", "{v}");
            assert_eq!(v["indexer"]["detail"]["install"], "failed", "{v}");
            assert_eq!(v["indexer"]["next"]["action"], "wait", "{v}");
            let hint = v["hint"].as_str().expect("a hint");
            assert!(hint.contains("`bite install-helper --force`"), "{hint}");
            assert!(!hint.contains('/'), "no path: {hint}");

            // It comes before what a source is missing.
            s.file = Some(passed(
                MINUTE,
                Some(record(&[(
                    "calendar",
                    entry(false, Some("needs_permission")),
                )])),
            ));
            let hint = s.status()["hint"].as_str().unwrap().to_string();
            assert!(hint.contains("bite install-helper"), "{hint}");
            // And after a daemon run by hand.
            s.beat.as_mut().unwrap().by_launchd = Some(false);
            let hint = s.status()["hint"].as_str().unwrap().to_string();
            assert!(hint.contains("started by hand"), "{hint}");

            // Installing: a wait, not a block.
            let mut s = Situation::new(Some(done(NOW - 20 * MINUTE)));
            s.agent = agent(State::Running, true, 4242);
            let mut installing = beat(NOW - MINUTE, true);
            installing.detail = json!({ "install": "installing" });
            s.beat = Some(installing);
            let v = s.status();
            assert_eq!(v["indexer"]["state"], "idle", "{v}");
            assert_eq!(v["indexer"]["detail"]["install"], "installing", "{v}");
            assert_eq!(v["indexer"]["next"]["action"], "wait", "{v}");
            assert!(v.get("hint").is_none(), "{v}");

            // Any other word is no word of ours.
            s.beat.as_mut().unwrap().detail = json!({ "install": "/Users/x/bin" });
            let v = s.status();
            assert_eq!(v["indexer"]["detail"]["install"], "unknown", "{v}");
        }

        /// `last_errors` surfaces exactly when non-empty; the rest of the
        /// payload is unchanged by it.
        /// Whatever a worker, the store or the OS wrote into a file or an
        /// error reaches every client that reads the status, so nothing that
        /// names a local path or a mailbox does: `window`, the hint, the tick's
        /// error and `last_errors` are all stripped.
        #[test]
        fn what_the_status_prints_names_no_local_path() {
            let leak = "cannot create batch tmp /Users/me/Library/Application Support/bite/crawl-1-3.x.tmp";
            let mut file = done(NOW - 20 * MINUTE);
            file["state"] = json!("failed");
            file["window"] = json!(format!("mirror batch write failed — {leak}"));
            file["failures"] = json!(1);
            let mut s = Situation::new(Some(file));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            let v = s.status();
            let text = v.to_string();
            assert!(!text.contains("/Users"), "{text}");
            assert!(!text.contains("Library"), "{text}");
            assert!(!text.contains("Application"), "{text}");
            assert!(
                v["last_crawl"]["window"]
                    .as_str()
                    .unwrap()
                    .contains("<path>"),
                "the window is kept, with the path gone: {v}"
            );
            assert!(
                v["hint"]
                    .as_str()
                    .unwrap()
                    .starts_with("the last crawl failed ("),
                "{v}"
            );

            // the tick's error, in the heartbeat and in the hint
            s.file = Some(done(NOW - 20 * MINUTE));
            s.beat.as_mut().unwrap().detail =
                json!({ "error": format!("index: unable to open {leak}") });
            let v = s.status();
            let text = v.to_string();
            assert!(
                !text.contains("/Users") && !text.contains("Library"),
                "{text}"
            );
            assert!(
                v["hint"]
                    .as_str()
                    .unwrap()
                    .contains("could not do what it decided: index: unable to open"),
                "{v}"
            );
            // an error that is not a string is still a thing a person must see
            s.beat.as_mut().unwrap().detail = json!({ "error": { "code": 5 } });
            assert!(
                s.status()["hint"]
                    .as_str()
                    .unwrap()
                    .contains("could not do what it decided"),
                "{}",
                s.status()
            );
            // a daemon that is gone has only history in its heartbeat
            s.agent = agent(State::Starting, false, 0);
            assert!(
                !s.status()
                    .get("hint")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .contains("last tick"),
                "{}",
                s.status()
            );

            // background failures
            s.last_errors = vec![format!("auto-ingest: {leak}")];
            let v = s.status();
            assert!(!v["last_errors"].to_string().contains("/Users"), "{v}");

            // a bulk job's window can name a mailbox and an account
            let mut bulk = done(NOW - 20 * MINUTE);
            bulk["job_id"] = json!("bulk-1");
            bulk["window"] = json!("'Receipts' in 'me@example.com'");
            let v = Situation::new(Some(bulk)).status();
            assert!(v["last_crawl"]["window"].is_null(), "{v}");
        }

        /// The indexer is blocked only when a person has something to do,
        /// and the hint says what: whatever blocked it.
        #[test]
        fn a_blocked_indexer_always_has_a_hint() {
            let mut file = done(NOW - 20 * MINUTE);
            file["state"] = json!("blocked");
            let mut s = Situation::new(Some(file));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            let v = s.status();
            assert_eq!(v["indexer"]["state"], "blocked", "{v}");
            let hint = v["hint"].as_str().expect("a hint");
            assert!(
                hint.contains("`bite doctor --fix`")
                    && hint.contains("`bite index rebuild --full`"),
                "{hint}"
            );
        }

        /// A crawl state the worker left `blocked` for `reason`, with its
        /// probe, written `age_ms` ago after a pass that ended before the
        /// mirrors.
        fn blocked_state(reason: &str, probe: &str, age_ms: u64) -> Value {
            json!({
                "job_id": "crawl-9", "state": "blocked", "processed": 0, "found": 0,
                "window": "blocked: Mail is not running", "failures": 2,
                "updated_at": rfc3339(NOW - age_ms), "mail_completed_at": NOW - 3 * DAY,
                "reason": reason, "probe": probe,
                "mirrors": record(&[
                    ("calendar", entry(false, Some("pending"))),
                    ("reminders", entry(false, Some("pending"))),
                    ("contacts", entry(false, Some("pending"))),
                ]),
            })
        }

        /// int-s3zjz1#ac3, #ac6 (dec-39q2g1, dec-5012a0): a blocked crawl names
        /// its reason and probe under `last_crawl`, as tokens and nowhere
        /// else; Mail's coverage names the reason and the mirrors were not
        /// reached; the indexer is blocked, `next` reports the hold of the
        /// reason, and the hint says what a person does for it.
        #[test]
        fn a_blocked_crawl_names_its_reason_its_hold_and_what_to_do() {
            let mut s = Situation::new(Some(blocked_state(
                "needs_permission",
                "mail_automation:-1743",
                MINUTE,
            )));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - 30_000, true));
            let v = s.status();
            let last = &v["last_crawl"];
            assert_eq!(last["state"], "blocked");
            assert_eq!(last["reason"], "needs_permission");
            assert_eq!(last["probe"], "mail_automation:-1743");
            assert_eq!(last["failures"], 2, "a block leaves the counter");
            assert_eq!(
                sorted_keys(last),
                [
                    "age_ms",
                    "failures",
                    "found",
                    "job_id",
                    "probe",
                    "processed",
                    "reason",
                    "state",
                    "updated_at",
                    "window"
                ]
            );
            assert_eq!(v["crawl"], json!({ "alive": false, "state": "idle" }));
            let coverage = &v["coverage"];
            assert_eq!(coverage["mail"]["synced"], false);
            assert_eq!(coverage["mail"]["reason"], "needs_permission");
            for source in ["calendar", "reminders", "contacts"] {
                assert_eq!(coverage[source]["reason"], "not_reached", "{source}");
            }
            assert_eq!(coverage["complete"], false);
            let indexer = &v["indexer"];
            assert_eq!(indexer["state"], "blocked");
            assert_eq!(
                indexer["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + 4 * MINUTE,
                    "in_ms": 4 * MINUTE,
                    "held_by": "spacing",
                }),
                "a missing permission is probed again 5 minutes after the block"
            );
            let hint = v["hint"].as_str().expect("a hint");
            assert!(hint.contains("`bite doctor --fix`"), "{hint}");
            assert!(hint.contains("Automation"), "{hint}");
            assert!(hint.contains("launchd"), "{hint}");
            assert!(
                hint.ends_with("crawls resume by themselves within about 5 minutes of the grant"),
                "{hint}"
            );

            // Mail closed: its own word, a 2-minute hold, and open Mail
            s.file = Some(blocked_state(
                "mail_not_running",
                "mail_automation:-600",
                MINUTE,
            ));
            let v = s.status();
            assert_eq!(v["last_crawl"]["reason"], "mail_not_running");
            assert_eq!(v["last_crawl"]["probe"], "mail_automation:-600");
            assert_eq!(v["coverage"]["mail"]["reason"], "mail_not_running");
            assert_eq!(v["indexer"]["state"], "blocked");
            assert_eq!(
                v["indexer"]["next"],
                json!({
                    "action": "crawl",
                    "at_ms": NOW + MINUTE,
                    "in_ms": MINUTE,
                    "held_by": "spacing",
                })
            );
            assert_eq!(
                v["hint"],
                "Mail is not running, and bite never opens it: open Mail, and the indexer retries every 2 minutes"
            );

            // a reason this build does not know: the crawl interval, and
            // `bite doctor` says what
            s.file = Some(blocked_state("something_new", "mail_accounts:none", MINUTE));
            let v = s.status();
            assert_eq!(v["last_crawl"]["reason"], "something_new");
            assert_eq!(v["coverage"]["mail"]["reason"], "something_new");
            assert_eq!(v["indexer"]["next"]["in_ms"], 14 * MINUTE);
            assert!(
                v["hint"]
                    .as_str()
                    .unwrap()
                    .contains("`bite doctor` says what"),
                "{v}"
            );

            // tokens only: anything else is left out, and Mail reads unknown
            let mut file = blocked_state("x", "y", MINUTE);
            file["reason"] = json!("Mail at /Users/me/Library is closed");
            file["probe"] = json!("mail_automation:-1743 /Users/me");
            s.file = Some(file);
            let v = s.status();
            assert!(v["last_crawl"].get("reason").is_none(), "{v}");
            assert!(v["last_crawl"].get("probe").is_none(), "{v}");
            assert_eq!(v["coverage"]["mail"]["reason"], "unknown");
            assert_eq!(v["indexer"]["next"]["in_ms"], 14 * MINUTE);
            assert!(!v.to_string().contains("/Users"), "{v}");

            // a fresh watermark is still synced: the block holds no data back
            let mut file = blocked_state("mail_not_running", "mail_automation:-600", MINUTE);
            file["mail_completed_at"] = json!(NOW - 2 * MINUTE);
            s.file = Some(file);
            let v = s.status();
            assert_eq!(v["coverage"]["mail"]["synced"], true);
            assert_eq!(v["coverage"]["mail"]["reason"], Value::Null);
            assert_eq!(
                v["indexer"]["next"]["held_by"], "spacing",
                "no watermark gate while blocked"
            );

            // a probe that found access granted after the block lifts it
            s.file = Some(blocked_state(
                "needs_permission",
                "mail_automation:-1743",
                MINUTE,
            ));
            s.access_granted_ms = Some(NOW - 10_000);
            assert_eq!(
                s.status()["indexer"]["next"],
                json!({ "action": "crawl", "at_ms": NOW, "in_ms": 0, "held_by": null })
            );
            s.access_granted_ms = None;

            // any other state carries neither key, whatever the file holds
            for state in ["failed", "done", "cancelled", "waiting_mail", "running"] {
                let mut file = blocked_state("needs_permission", "mail_automation:-1743", MINUTE);
                file["state"] = json!(state);
                s.file = Some(file);
                s.alive = false;
                let v = s.status();
                assert!(v["last_crawl"].get("reason").is_none(), "{state}: {v}");
                assert!(v["last_crawl"].get("probe").is_none(), "{state}: {v}");
                assert_ne!(
                    v["coverage"]["mail"]["reason"], "needs_permission",
                    "{state}"
                );
                s.alive = true;
                let v = s.status();
                assert!(v["crawl"].get("reason").is_none(), "{state}: {v}");
                assert!(v["crawl"].get("probe").is_none(), "{state}: {v}");
            }
            // a worker alive beside a blocked file is the present: a crawl
            // starting, with none of the block's words
            let mut s = Situation::new(Some(blocked_state(
                "needs_permission",
                "mail_automation:-1743",
                MINUTE,
            )));
            s.alive = true;
            let v = s.status();
            assert_eq!(v["crawl"]["state"], "running");
            assert!(v["crawl"].get("reason").is_none(), "{v}");
        }

        /// int-s3zjz1#ac3: a `bite mcp` server with no indexer on duty starts
        /// crawls itself, and probes a blocked crawl on the daemon's own
        /// rule: never inside the hold of its reason, at once after a probe
        /// found access granted, and whatever the failure counter says.
        #[test]
        fn the_lazy_path_probes_a_blocked_crawl_on_the_daemons_cadence() {
            let cap = 24 * 60 * MINUTE;
            let due = |reason: &str, age_ms: u64, failures: u64, granted: Option<u64>| {
                let mut file = blocked_state(reason, "mail_automation:-1743", age_ms);
                file["failures"] = json!(failures);
                blocked_probe_due(&file, None, granted, NOW, cap)
            };
            for (reason, hold) in [
                ("mail_not_running", 2 * MINUTE),
                ("needs_permission", 5 * MINUTE),
                ("something_new", 15 * MINUTE),
            ] {
                assert!(!due(reason, hold - 1, 0, None), "{reason}: inside the hold");
                assert!(due(reason, hold, 0, None), "{reason}: the hold has passed");
                assert!(due(reason, hold, 9, None), "{reason}: no failure backoff");
                assert!(
                    due(reason, MINUTE, 0, Some(NOW - 10_000)),
                    "{reason}: a grant after the block lifts it"
                );
                assert!(
                    !due(reason, MINUTE, 0, Some(NOW - 2 * MINUTE)),
                    "{reason}: a grant before the block does not"
                );
            }
            // this process's own last attempt holds as long as the block's word
            let file = blocked_state("needs_permission", "mail_automation:-1743", 20 * MINUTE);
            assert!(!blocked_probe_due(
                &file,
                Some(NOW - MINUTE),
                None,
                NOW,
                cap
            ));
            assert!(blocked_probe_due(
                &file,
                Some(NOW - 5 * MINUTE),
                None,
                NOW,
                cap
            ));
        }

        /// int-s3zjz1#ac3, through the lazy path's whole decision with its
        /// clocks: a server called every minute while the crawl is blocked
        /// for a permission re-probes it every 5 minutes (the block's hold,
        /// not the 15-minute cooldown), only a real re-probe is stamped, a
        /// grant lifts the block at the next call, and a block neither
        /// spends nor waits for the cooldown of the other states.
        #[test]
        fn the_lazy_path_holds_a_blocked_crawl_by_its_own_hold_and_lifts_it_on_a_grant() {
            let cap = 24 * 60 * MINUTE;
            let clocks = LazyClocks {
                last_call_ms: AtomicU64::new(0),
                last_probe_ms: AtomicU64::new(0),
            };
            // The block's last word, 20 minutes before NOW; every re-probe
            // ends blocked again, which a server reads as the same word
            // moved on (the worker rewrites the state).
            let mut file = blocked_state("needs_permission", "mail_automation:-1743", 20 * MINUTE);
            let mut grant: Option<u64> = None;
            let call = |at: u64, file: &Value, grant: Option<u64>| {
                lazy_spawn_due(
                    file,
                    at,
                    &clocks,
                    || grant,
                    cap,
                    24,
                    || panic!("a blocked crawl never asks whether a crawler runs"),
                )
            };
            let mut probes = Vec::new();
            for minute in 0..16 {
                let at = NOW + minute * MINUTE;
                if call(at, &file, grant) {
                    probes.push(minute);
                    // the re-probe ends blocked again a second later
                    file["updated_at"] = json!(rfc3339(at + 1000));
                }
            }
            assert_eq!(
                probes,
                vec![0, 6, 12],
                "every 5 minutes after the last word"
            );
            assert_eq!(
                clocks.last_probe_ms.load(Ordering::SeqCst),
                NOW + 12 * MINUTE
            );
            assert_eq!(
                clocks.last_call_ms.load(Ordering::SeqCst),
                0,
                "a block spends no cooldown"
            );
            // a person grants access a minute after the last re-probe: the
            // next call probes at once, though the hold has 3 minutes to go
            let after = NOW + 13 * MINUTE;
            grant = Some(after);
            assert!(
                call(after + 1000, &file, grant),
                "the grant lifts the block"
            );
            // ... once: that start spent it, and a crawl that died before
            // writing waits out the hold like any other
            assert!(!call(after + 2000, &file, grant), "the grant is spent");
            assert!(!call(after + 4 * MINUTE, &file, grant));
            assert!(call(after + 1000 + 5 * MINUTE, &file, grant));
            // a stamp from the future (the clock stepped back) lifts nothing
            let mut fresh = blocked_state("needs_permission", "mail_automation:-1743", MINUTE);
            fresh["updated_at"] = json!(rfc3339(NOW + 40 * MINUTE));
            let clocks = LazyClocks {
                last_call_ms: AtomicU64::new(0),
                last_probe_ms: AtomicU64::new(NOW + 40 * MINUTE),
            };
            assert!(!lazy_spawn_due(
                &fresh,
                NOW + 41 * MINUTE,
                &clocks,
                || Some(NOW + 50 * MINUTE),
                cap,
                24,
                || false,
            ));

            // any other state keeps the 15-minute cooldown per call, a
            // block before it notwithstanding
            let clocks = LazyClocks {
                last_call_ms: AtomicU64::new(0),
                last_probe_ms: AtomicU64::new(0),
            };
            let never = json!({ "state": "never_run" });
            assert!(lazy_spawn_due(
                &never,
                NOW,
                &clocks,
                || None,
                cap,
                24,
                || false
            ));
            assert!(!lazy_spawn_due(
                &never,
                NOW + 14 * MINUTE,
                &clocks,
                || None,
                cap,
                24,
                || false
            ));
            assert!(lazy_spawn_due(
                &never,
                NOW + 15 * MINUTE,
                &clocks,
                || None,
                cap,
                24,
                || false
            ));
        }

        /// Text from files is cut down to words that name no file.
        #[test]
        fn scrub_replaces_every_word_that_names_a_file_and_cuts_the_rest() {
            assert_eq!(scrub("plain words stay", 80), "plain words stay");
            assert_eq!(scrub("and/or a/b stay", 80), "and/or a/b stay");
            assert_eq!(
                scrub(
                    "open '/Users/x/Library/Application Support/bite/index' failed",
                    80
                ),
                "open <path> failed"
            );
            assert_eq!(
                scrub("see ~/Library/x and /tmp/y", 80),
                "see <path> and <path>"
            );
            assert_eq!(scrub("  a \n\t b  ", 80), "a b");
            let long = scrub(&"word ".repeat(100), 20);
            assert_eq!(long.chars().count(), 20);
            assert!(long.ends_with('…'));
        }

        #[test]
        fn status_json_surfaces_last_errors_only_when_present() {
            let mut s = Situation::new(Some(done(NOW - MINUTE)));
            let v = s.status();
            assert!(v.get("last_errors").is_none(), "{v}");
            assert_eq!(v["total"], 12);
            assert_eq!(v["per_app"], json!([{ "app": "mail", "rows": 12 }]));
            assert_eq!(v["fts_indexed"], true);
            assert_eq!(v["newest_updated_ms"], Value::Null);
            assert_eq!(v["pending_batches"], 0);
            assert_eq!(v["jobs"]["pending_batches"], 0);

            // non-empty: the entries verbatim
            s.last_errors = vec![
                "auto-ingest: boom".to_string(),
                "fts-refresh: e1".to_string(),
            ];
            let v = s.status();
            assert_eq!(
                v["last_errors"],
                json!(["auto-ingest: boom", "fts-refresh: e1"])
            );

            // pending batches are the staged and the quarantined ones together
            s.staged = 1;
            s.quarantined = 2;
            assert_eq!(s.status()["pending_batches"], 3);

            // recorded purge scopes, only when there are any
            assert!(v.get("purge_scopes").is_none(), "{v}");
            s.purge_scopes.push(bite_index::PurgeScope {
                app: Some("mail".to_string()),
                container: Some("Archive".to_string()),
                recorded_ms: Some(1_733_600_000_000),
            });
            assert_eq!(
                s.status()["purge_scopes"],
                json!([{ "app": "mail", "container": "Archive", "recorded_ms": 1_733_600_000_000i64 }])
            );
        }

        /// Every mirror synced a minute ago, in a pass that began then.
        fn five_synced() -> Value {
            let mut five = record(&[
                ("calendar", entry(true, None)),
                ("reminders", entry(true, None)),
                ("contacts", entry(true, None)),
                ("notes", entry(true, None)),
                ("messages", entry(true, None)),
            ]);
            for source in &SOURCES[1..] {
                five[*source]["watermark_ms"] = json!(NOW - MINUTE);
            }
            five
        }

        /// A finished crawl written `age_ms` ago, watermark as old, every
        /// mirror synced, with the backfill cursor the worker writes.
        fn backfilled(age_ms: u64, edge_ms: u64, complete: bool) -> Value {
            let mut file = passed(age_ms, Some(five_synced()));
            file["backfill_edge_ms"] = json!(edge_ms);
            file["backfill_complete"] = json!(complete);
            file
        }

        /// int-gmrvvh#ac6: a fresh watermark over a backfill that has not
        /// reached the horizon is not synced: `coverage.mail` reads
        /// `backfill_pending` with its edge, `complete` is false, the hint
        /// says the indexer goes on by itself, and `indexer.next` is a crawl
        /// held by the spacing alone, never by the watermark. A complete
        /// backfill, or an older worker's state with no cursor, is synced.
        #[test]
        fn a_pending_backfill_reads_backfill_pending_and_is_not_complete() {
            let edge = NOW - 100 * DAY;
            let mut s = Situation::new(Some(backfilled(MINUTE, edge, false)));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            let v = s.status();
            let mail = &v["coverage"]["mail"];
            assert_eq!(mail["synced"], false, "{v}");
            assert_eq!(mail["reason"], "backfill_pending", "{v}");
            assert_eq!(mail["backfill_edge_ms"], edge);
            assert_eq!(mail["backfill_complete"], false);
            assert_eq!(v["coverage"]["complete"], false);
            for source in &SOURCES[1..] {
                assert_eq!(v["coverage"][*source]["synced"], true, "{source}: {v}");
            }
            let hint = v["hint"].as_str().unwrap_or_default();
            assert!(
                hint.contains("catching up on older Mail by itself")
                    && hint.contains("a mailbox may be skipped every time")
                    && hint.contains("`last_errors` in `bite index status`")
                    && hint.contains("`bite doctor`")
                    && !hint.contains("rebuild"),
                "{v}"
            );
            // The crawl that walks the next windows: held by the spacing
            // after the state's last word, a minute ago.
            assert_eq!(v["indexer"]["next"]["action"], "crawl", "{v}");
            assert_eq!(v["indexer"]["next"]["held_by"], "spacing", "{v}");
            assert_eq!(
                v["indexer"]["next"]["at_ms"],
                NOW - MINUTE + crate::daemon::CRAWL_DUE_MS
            );
            // The last word a whole interval old, the watermark a minute:
            // due now, where a complete backfill waits for the watermark.
            let mut file = backfilled(MINUTE, edge, false);
            file["updated_at"] = json!(rfc3339(NOW - crate::daemon::CRAWL_DUE_MS));
            s.file = Some(file.clone());
            let next = s.status()["indexer"]["next"].clone();
            assert_eq!(next["held_by"], Value::Null, "{next}");
            assert_eq!(next["in_ms"], 0, "{next}");
            file["backfill_complete"] = json!(true);
            s.file = Some(file);
            assert_eq!(s.status()["indexer"]["next"]["held_by"], "watermark");

            // The backfill at the horizon: synced, complete, nothing to say.
            s.file = Some(backfilled(MINUTE, NOW - MAIL_HORIZON_MS, true));
            let v = s.status();
            assert_eq!(v["coverage"]["mail"]["synced"], true, "{v}");
            assert_eq!(v["coverage"]["mail"]["reason"], Value::Null);
            assert_eq!(v["coverage"]["mail"]["backfill_complete"], true);
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert!(v.get("hint").is_none(), "{v}");

            // An older worker's state: a watermark and no cursor at all
            // reads as complete (asm-703mbm).
            s.file = Some(passed(MINUTE, Some(five_synced())));
            let v = s.status();
            assert_eq!(v["coverage"]["mail"]["backfill_edge_ms"], Value::Null);
            assert_eq!(v["coverage"]["mail"]["backfill_complete"], true);
            assert_eq!(v["coverage"]["complete"], true, "{v}");

            // A crawler alive still says `crawling`; a stale watermark still
            // says `stale`; a failed crawl still says why.
            s.file = Some(backfilled(MINUTE, edge, false));
            s.alive = true;
            assert_eq!(s.status()["coverage"]["mail"]["reason"], "crawling");
            s.alive = false;
            s.file = Some(backfilled(2 * crate::daemon::CRAWL_DUE_MS, edge, false));
            assert_eq!(s.status()["coverage"]["mail"]["reason"], "stale");
            let mut failed = backfilled(MINUTE, edge, false);
            failed["state"] = json!("failed");
            s.file = Some(failed);
            assert_eq!(s.status()["coverage"]["mail"]["reason"], "crawl_failed");
            // No watermark: never crawled, whatever the cursor says.
            let mut first = backfilled(MINUTE, edge, true);
            first.as_object_mut().unwrap().remove("mail_completed_at");
            s.file = Some(first);
            let mail = s.status()["coverage"]["mail"].clone();
            assert_eq!(mail["reason"], "never_crawled");
            assert_eq!(mail["backfill_complete"], false);
        }

        /// int-gmrvvh#ac6: mirrors are retried on every pass until each is
        /// synced: a mirror refused in one pass reads synced once a later
        /// pass's entry says so, and nothing in the status latches the
        /// failure (the worker runs every mirror after every `done` Mail
        /// pass, whatever its last outcome).
        #[test]
        fn a_mirror_refused_in_one_pass_reads_synced_after_a_later_pass_syncs_it() {
            let pass = |reminders: Value, age_ms: u64| {
                let mut mirrors = five_synced();
                mirrors["reminders"] = reminders;
                backfilled(age_ms, NOW - MAIL_HORIZON_MS, true)
                    .as_object()
                    .cloned()
                    .map(|mut file| {
                        file.insert("mirrors".to_string(), mirrors);
                        Value::Object(file)
                    })
                    .expect("a state")
            };
            // The first pass: Reminders refused.
            let mut s = Situation::new(Some(pass(
                entry(false, Some("needs_permission")),
                20 * MINUTE,
            )));
            let v = s.status();
            assert_eq!(v["coverage"]["reminders"]["synced"], false);
            assert_eq!(v["coverage"]["reminders"]["reason"], "needs_permission");
            assert_eq!(v["coverage"]["complete"], false);
            // The next pass begins: every mirror pending while it runs.
            let mut pending = entry(false, Some("pending"));
            pending["watermark_ms"] = Value::Null;
            s.file = Some(pass(pending, 20 * MINUTE));
            s.alive = true;
            assert_eq!(s.status()["coverage"]["reminders"]["reason"], "pending");
            // It ends with Reminders synced: synced, and complete again.
            s.alive = false;
            s.file = Some(pass(entry(true, None), MINUTE));
            let v = s.status();
            assert_eq!(
                v["coverage"]["reminders"],
                json!({ "rows": 0, "synced": true, "reason": null }),
                "{v}"
            );
            assert_eq!(v["coverage"]["complete"], true, "{v}");
        }

        /// A mirror's `pending` entry, as a pass's `begin` writes it over the
        /// entry of the pass before: this pass's start in `at_ms`, and the
        /// start of the last pass in which it synced in `watermark_ms`.
        fn pending_since(watermark_ms: Option<u64>) -> Value {
            json!({
                "synced": false, "reason": "pending", "at_ms": NOW - MINUTE,
                "rows": null, "watermark_ms": watermark_ms,
            })
        }

        /// A live delta pass that began a minute ago, after a complete pass
        /// whose watermark is `watermark_age_ms` old; each mirror `pending`
        /// with its last sync as old.
        fn delta_pass(watermark_age_ms: u64) -> Value {
            let mut mirrors = json!({ "job_id": "crawl-3" });
            for source in &SOURCES[1..] {
                mirrors[*source] = pending_since(Some(NOW - watermark_age_ms));
            }
            json!({
                "job_id": "crawl-3", "state": "running", "processed": 0, "found": 0,
                "window": "delta", "failures": 0,
                "updated_at": rfc3339(NOW - MINUTE),
                "mail_completed_at": NOW - watermark_age_ms,
                "backfill_edge_ms": NOW - MAIL_HORIZON_MS,
                "backfill_complete": true,
                "mirrors": mirrors,
            })
        }

        /// int-gmrvvh#ac7: once complete, the index stays `complete: true`
        /// while its next delta crawl runs (dec-5av4k8): with a crawler alive
        /// after a complete pass whose watermark is under an hour old, Mail
        /// counts as current and a `pending` mirror as the sync of its last
        /// pass, while each source still says the present (`crawling`,
        /// `pending`). It turns false when a pass has been missed: the hour
        /// gone with no completed pass, a mirror that did not sync in its
        /// last finished pass, or nothing alive.
        #[test]
        fn complete_stays_complete_across_a_delta_pass_until_a_pass_is_missed() {
            assert_eq!(COMPLETE_HOLD_MS, 4 * crate::daemon::CRAWL_DUE_MS);
            assert_eq!(COMPLETE_HOLD_MS, 60 * MINUTE);
            let complete = |file: Value, alive: bool| {
                let mut s = Situation::new(Some(file));
                s.alive = alive;
                s.stats = stats(&[("mail", 12), ("calendar", 3)]);
                s.status()
            };
            // Twenty minutes after the last pass, the next one running.
            let v = complete(delta_pass(20 * MINUTE), true);
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert_eq!(v["coverage"]["mail"]["synced"], false);
            assert_eq!(v["coverage"]["mail"]["reason"], "crawling");
            assert_eq!(v["coverage"]["calendar"]["reason"], "pending");
            assert_eq!(v["coverage"]["calendar"]["synced"], false);
            // Up to the hour, not at it.
            assert_eq!(
                complete(delta_pass(COMPLETE_HOLD_MS - 1), true)["coverage"]["complete"],
                true
            );
            assert_eq!(
                complete(delta_pass(COMPLETE_HOLD_MS), true)["coverage"]["complete"],
                false,
                "an hour with no completed pass: one was missed"
            );
            // Nothing alive: the pass ended before the mirrors, and nothing is
            // held.
            let v = complete(delta_pass(20 * MINUTE), false);
            assert_eq!(v["coverage"]["complete"], false, "{v}");
            assert_eq!(v["coverage"]["calendar"]["reason"], "not_reached");
            // A mirror whose last sync is older than the hour did not sync in
            // its last finished pass.
            let mut file = delta_pass(20 * MINUTE);
            file["mirrors"]["contacts"] = pending_since(Some(NOW - 2 * COMPLETE_HOLD_MS));
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
            // …or never synced at all.
            let mut file = delta_pass(20 * MINUTE);
            file["mirrors"]["notes"] = pending_since(None);
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
            // A mirror this pass has already run reads as it ended: refused
            // is not complete, synced is.
            let mut file = delta_pass(20 * MINUTE);
            file["mirrors"]["reminders"] = entry(false, Some("needs_permission"));
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
            let mut file = delta_pass(20 * MINUTE);
            file["mirrors"]["reminders"] = entry(true, None);
            assert_eq!(complete(file, true)["coverage"]["complete"], true);
            // A pending backfill was never complete, live or not.
            let mut file = delta_pass(20 * MINUTE);
            file["backfill_complete"] = json!(false);
            file["backfill_edge_ms"] = json!(NOW - 100 * DAY);
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
            // No watermark: no pass to hold.
            let mut file = delta_pass(20 * MINUTE);
            file.as_object_mut().unwrap().remove("mail_completed_at");
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
            // A watermark from a clock far ahead says nothing.
            let mut file = delta_pass(20 * MINUTE);
            file["mail_completed_at"] = json!(NOW + 2 * crate::daemon::CRAWL_DUE_MS);
            assert_eq!(complete(file, true)["coverage"]["complete"], false);
        }

        /// int-6e1r07#ac6: `status_json` is a pure function of its inputs.
        /// The assembly reads no file, starts no process and reads no clock,
        /// so every rule of the shape is a table test, and the same parts
        /// always print the same answer. A tripwire: a read or a probe put
        /// back into the assembly compiles and passes every other test.
        #[test]
        fn status_json_is_a_pure_function_of_its_inputs() {
            let src = include_str!("index.rs");
            // The assembly is everything from `with_purge_scopes`, which
            // `status` hands its result to, up to the process management. The
            // two readers it feeds on, `status` and `crawl_state_file`, sit
            // before it and are the only places a status may read.
            let from = src
                .find("fn with_purge_scopes(")
                .expect("the assembly starts at with_purge_scopes");
            let to = src
                .find("// ── detached crawl process management ──")
                .expect("the assembly ends before the process management");
            let block = &src[from..to];
            assert!(
                block.contains("fn status_json("),
                "the assembly is still here"
            );
            assert!(block.contains("fn status_hint("));
            for (what, why) in [
                ("std::fs::", "a file read"),
                ("std::process::Command", "a process"),
                ("data_dir()", "the data dir"),
                ("now_ms()", "the clock"),
                ("daemon_alive", "a probe of the daemon"),
                ("live_crawler_pid", "a probe of the crawler"),
                ("read_heartbeat", "a read of the heartbeat"),
                ("agent_status", "a read of the login item"),
                ("backoff_cap_ms", "a read of the config"),
                ("Config::", "a read of the config"),
            ] {
                assert!(
                    !block.contains(what),
                    "the assembly must hold no {why}: found {what}"
                );
            }

            // The same parts, the same answer.
            let mut s = Situation::new(Some(passed(
                MINUTE,
                Some(record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("needs_permission"))),
                    ("contacts", entry(true, None)),
                ])),
            )));
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - MINUTE, true));
            s.staged = 1;
            s.last_errors = vec!["auto-ingest: boom".to_string()];
            assert_eq!(s.status(), s.status());
            // …and nothing of this machine is in it: the answer reaches every
            // client
            let text = s.status().to_string();
            for mine in [
                std::env::var("HOME").unwrap_or_default(),
                "/Users/".to_string(),
                "/private/".to_string(),
            ] {
                assert!(!text.contains(&mine), "a local path in the answer: {text}");
            }
        }

        /// int-bc6pqk#ac3: the crawl state's `mail_disk` is passed on only as
        /// one of the four tokens; anything else (another word, another case,
        /// a path, another type, no key) reads as no token.
        #[test]
        fn mail_disk_is_read_only_as_one_of_the_four_tokens() {
            for token in MAIL_DISK_STATES {
                assert_eq!(mail_disk_token(Some(&json!(token))), Some(token));
            }
            for other in [
                json!("READY"),
                json!("ready "),
                json!(""),
                json!("denied"),
                json!("no_access:-1"),
                json!("/Users/x/Library/Mail/V10"),
                json!(1),
                json!(true),
                json!({ "state": "ready" }),
                json!(["ready"]),
                Value::Null,
            ] {
                assert_eq!(mail_disk_token(Some(&other)), None, "{other}");
            }
            assert_eq!(mail_disk_token(None), None);
            assert_eq!(mail_disk_from_state(None, NOW), None);
            assert_eq!(
                mail_disk_from_state(Some(&json!({ "state": "done" })), NOW),
                None
            );
            assert_eq!(
                mail_disk_from_state(
                    Some(&json!({ "mail_disk": "unknown_schema", "mail_disk_at_ms": NOW })),
                    NOW
                ),
                Some("unknown_schema")
            );
            assert_eq!(
                mail_disk_from_state(
                    Some(&json!({ "mail_disk": "READY", "mail_disk_at_ms": NOW })),
                    NOW
                ),
                None
            );
        }

        /// int-bc6pqk#ac3: the token is shown only while its stamp is
        /// fresh: written within `MAIL_DISK_FRESH_MS` (an hour) and no more
        /// than one crawl interval ahead of the clock. A missing stamp, one
        /// of another type, a stale one or one from a clock far ahead is
        /// unknown (null), whatever the token says.
        #[test]
        fn a_mail_disk_token_counts_only_while_its_stamp_is_fresh() {
            assert_eq!(MAIL_DISK_FRESH_MS, 60 * MINUTE);
            let read = |at: Value| {
                mail_disk_from_state(
                    Some(&json!({ "mail_disk": "no_access", "mail_disk_at_ms": at })),
                    NOW,
                )
            };
            let due = crate::daemon::CRAWL_DUE_MS;
            // fresh: now, a minute ago, exactly an hour ago, a little ahead
            for at in [
                NOW,
                NOW - MINUTE,
                NOW - MAIL_DISK_FRESH_MS,
                NOW + MINUTE,
                NOW + due,
            ] {
                assert_eq!(read(json!(at)), Some("no_access"), "{at}");
            }
            // stale, or ahead by more than an interval
            for at in [NOW - MAIL_DISK_FRESH_MS - 1, 0, NOW + due + 1, u64::MAX] {
                assert_eq!(read(json!(at)), None, "{at}");
            }
            // missing, or not a whole non-negative number
            for at in [
                Value::Null,
                json!("1733700400000"),
                json!(-1),
                json!(1.5),
                json!(true),
            ] {
                assert_eq!(read(at.clone()), None, "{at}");
            }
            assert_eq!(
                mail_disk_from_state(Some(&json!({ "mail_disk": "no_access" })), NOW),
                None,
                "no stamp"
            );

            // and so in `bite index status`: the hint and the key go with it
            let status = |at: Value| {
                healthy(json!({ "mail_disk": "no_access", "mail_disk_at_ms": at })).status()
            };
            let fresh = status(json!(NOW - MINUTE));
            assert_eq!(fresh["mail_disk"], "no_access", "{fresh}");
            assert!(
                fresh["hint"]
                    .as_str()
                    .is_some_and(|h| h.contains("Full Disk Access")),
                "{fresh}"
            );
            for at in [
                json!(NOW - 2 * MAIL_DISK_FRESH_MS),
                json!(NOW + 2 * due),
                Value::Null,
            ] {
                let v = status(at.clone());
                assert!(v["mail_disk"].is_null(), "{at}: {v}");
                assert!(
                    v.get("hint").is_none(),
                    "{at}: no hint from a stale token: {v}"
                );
            }
        }

        /// int-bc6pqk#ac3: `bite index status` always carries `mail_disk`, the
        /// token the indexer's worker wrote, or null; a word outside the four
        /// never reaches the output, nor does anything it held.
        #[test]
        fn index_status_reports_mail_disk_as_a_token_or_null() {
            for token in MAIL_DISK_STATES {
                let v = healthy(json!({ "mail_disk": token, "mail_disk_at_ms": NOW - MINUTE }))
                    .status();
                assert_eq!(v["mail_disk"], token, "{v}");
            }
            // No crawl state, no key, an unreadable file: null, and there.
            let v = Situation::new(None).status();
            assert!(v.get("mail_disk").is_some_and(Value::is_null), "{v}");
            let v = healthy(json!({})).status();
            assert!(v.get("mail_disk").is_some_and(Value::is_null), "{v}");
            let v = Situation::new(Some(json!({ "state": "unknown" }))).status();
            assert!(v["mail_disk"].is_null(), "{v}");
            for other in [
                json!("/Users/someone/Library/Mail/V10/MailData"),
                json!("someone@example.com"),
                json!("READY"),
            ] {
                let v = healthy(json!({ "mail_disk": other, "mail_disk_at_ms": NOW - MINUTE }))
                    .status();
                assert!(v["mail_disk"].is_null(), "{v}");
                let text = v.to_string();
                assert!(!text.contains("someone"), "{text}");
                assert!(!text.contains("READY"), "{text}");
            }
        }

        /// int-20h904#ac3, int-20h904#ac5: `coverage.mail.source` is the
        /// crawl state's `mail_source` when it is `disk` or `apple_events`,
        /// and null otherwise (no file, no key, an older worker, a word this
        /// build does not know); `source_reason` is the fallback's token,
        /// only beside `apple_events`. Both keys are always there.
        #[test]
        fn coverage_mail_source_is_disk_or_apple_events_with_the_fallbacks_reason() {
            let mail = |extra: Value| healthy(extra).status()["coverage"]["mail"].clone();
            let pair = |m: &Value| (m["source"].clone(), m["source_reason"].clone());
            assert_eq!(
                pair(&mail(json!({ "mail_source": "disk" }))),
                (json!("disk"), Value::Null)
            );
            assert_eq!(
                pair(&mail(
                    json!({ "mail_source": "apple_events", "mail_source_reason": "no_access" })
                )),
                (json!("apple_events"), json!("no_access"))
            );
            assert_eq!(
                pair(&mail(json!({ "mail_source": "apple_events" }))),
                (json!("apple_events"), Value::Null),
                "a pass the disk was not asked for (a --mailbox crawl) names no reason"
            );
            // a reason beside a disk pass, or one that is not a token, is not passed on
            for extra in [
                json!({ "mail_source": "disk", "mail_source_reason": "no_access" }),
                json!({ "mail_source": "apple_events", "mail_source_reason": "/Users/someone" }),
                json!({ "mail_source": "apple_events", "mail_source_reason": 3 }),
            ] {
                let m = mail(extra.clone());
                assert!(m["source_reason"].is_null(), "{extra}: {m}");
                assert!(!m.to_string().contains("someone"));
            }
            // unknown: null, and the keys are there
            for extra in [
                json!({}),
                json!({ "mail_source": "DISK" }),
                json!({ "mail_source": "/Users/someone/Library/Mail" }),
                json!({ "mail_source": null, "mail_source_reason": "no_access" }),
            ] {
                let m = mail(extra.clone());
                assert!(m.get("source").is_some_and(Value::is_null), "{extra}: {m}");
                assert!(
                    m.get("source_reason").is_some_and(Value::is_null),
                    "{extra}: {m}"
                );
            }
            let m = Situation::new(None).status()["coverage"]["mail"].clone();
            assert!(m.get("source").is_some_and(Value::is_null), "{m}");
        }

        /// int-20h904#ac3: a disk pass that finished writes `done`, a fresh
        /// `mail_completed_at` and no backfill key (dec-nnrtcj): Mail is
        /// synced and, with the mirrors synced, the index complete after
        /// that one pass. A disk pass the row budget cut short restarts the
        /// cursor at its stamp (`backfill_edge_ms` = the watermark,
        /// `backfill_complete: false`) and reads `backfill_pending`.
        #[test]
        fn a_disk_pass_with_no_backfill_keys_completes_mail_in_one_pass() {
            let all_synced = |s: &mut Situation| {
                let mirrors = &mut s.file.as_mut().unwrap()["mirrors"];
                mirrors["notes"] = entry(true, None);
                mirrors["messages"] = entry(true, None);
            };
            let mut s = healthy(json!({ "mail_source": "disk" }));
            all_synced(&mut s);
            let file = s.file.as_ref().unwrap();
            assert!(
                file.as_object()
                    .unwrap()
                    .keys()
                    .all(|k| !k.starts_with("backfill_")),
                "{file}"
            );
            let v = s.status();
            let mail = &v["coverage"]["mail"];
            assert_eq!(mail["synced"], true, "{v}");
            assert!(mail["reason"].is_null(), "{v}");
            assert_eq!(mail["backfill_complete"], true, "{v}");
            assert!(mail["backfill_edge_ms"].is_null(), "{v}");
            assert_eq!(mail["source"], "disk");
            assert_eq!(v["coverage"]["complete"], true, "{v}");
            assert!(v.get("hint").is_none(), "{v}");

            // the row-budget case: the cursor restarted at the stamp
            let mut s = healthy(json!({
                "mail_source": "disk",
                "backfill_edge_ms": NOW - MINUTE,
                "backfill_complete": false,
            }));
            all_synced(&mut s);
            let v = s.status();
            let mail = &v["coverage"]["mail"];
            assert_eq!(mail["synced"], false, "{v}");
            assert_eq!(mail["reason"], "backfill_pending", "{v}");
            assert_eq!(mail["backfill_complete"], false, "{v}");
            assert_eq!(v["coverage"]["complete"], false, "{v}");
        }

        /// int-bc6pqk#ac3: `no_access` names Full Disk Access and the command
        /// that opens its pane, `unknown_schema` the command that prints the
        /// layout; `ready`, `not_found` and no token give no hint. Neither
        /// names a path, an account or a mailbox.
        #[test]
        fn the_mail_disk_hint_names_full_disk_access_or_the_layout_command() {
            let hint = |token: Option<&str>| {
                let extra = token.map_or(
                    json!({}),
                    |token| json!({ "mail_disk": token, "mail_disk_at_ms": NOW - MINUTE }),
                );
                healthy(extra).status().get("hint").cloned()
            };
            let no_access = hint(Some("no_access")).expect("a hint for no_access");
            let no_access = no_access.as_str().expect("a string");
            assert_eq!(
                no_access,
                "Mail reads can be much faster: add the `bite` that `bite daemon status` names \
                 under `program` to System Settings > Privacy & Security > Full Disk Access \
                 (`bite doctor --fix` opens the pane); nothing breaks without it"
            );
            let unknown = hint(Some("unknown_schema")).expect("a hint for unknown_schema");
            assert_eq!(
                unknown,
                "Mail's database has a layout this bite does not know: `bite doctor --mail-disk` \
                 prints its table and column names and counts (no mail) to share"
            );
            for quiet in [Some("ready"), Some("not_found"), None] {
                assert_eq!(hint(quiet), None, "{quiet:?}");
            }
            for text in [no_access, unknown.as_str().unwrap()] {
                assert!(
                    !text.contains('/') && !text.contains('~') && !text.contains('@'),
                    "{text}"
                );
            }
        }

        /// int-bc6pqk#ac3, dec-0z2t2q: the Mail disk hint is the last in the
        /// order. Whatever else has a hint keeps it, the backfill gaps (the
        /// last before it) included; it shows only when nothing else claims
        /// the hint.
        #[test]
        fn every_other_hint_wins_over_the_mail_disk_hint() {
            for token in ["no_access", "unknown_schema"] {
                let disk = json!({ "mail_disk": token, "mail_disk_at_ms": NOW - MINUTE });

                // the indexer is not installed
                let mut s = healthy(disk.clone());
                s.agent = agent(State::NotInstalled, false, 0);
                assert!(
                    s.hint().contains("`bite daemon install`"),
                    "{token}: {}",
                    s.hint()
                );

                // a mirror was refused
                let mut s = healthy(disk.clone());
                s.file.as_mut().unwrap()["mirrors"]["calendar"] =
                    entry(false, Some("needs_permission"));
                assert!(
                    s.hint().starts_with("Calendar did not sync"),
                    "{token}: {}",
                    s.hint()
                );

                // Messages needs Full Disk Access: its own words, not Mail's
                let mut s = healthy(disk.clone());
                s.file.as_mut().unwrap()["mirrors"]["messages"] =
                    entry(false, Some("full_disk_access"));
                assert!(
                    s.hint().starts_with("Messages needs Full Disk Access"),
                    "{token}: {}",
                    s.hint()
                );

                // staged batches
                let mut s = healthy(disk.clone());
                s.staged = 2;
                assert!(
                    s.hint().starts_with("2 staged batches"),
                    "{token}: {}",
                    s.hint()
                );

                // the backfill gaps, the hint before it
                let mut extra = disk.clone();
                extra["backfill_gaps"] = json!([{ "from_ms": 1, "to_ms": 2 }]);
                let s = healthy(extra);
                assert!(
                    s.hint().starts_with("1 window of older Mail"),
                    "{token}: {}",
                    s.hint()
                );

                // and nothing else: the Mail disk hint
                assert!(
                    healthy(disk).hint().contains(if token == "no_access" {
                        "Full Disk Access"
                    } else {
                        "`bite doctor --mail-disk`"
                    }),
                    "{token}"
                );
            }
        }

        /// int-6e1r07#ac7: docs/protocol.md carries the `index_status`
        /// skeleton, and it matches what `status_json` emits, key for key at
        /// every nesting level, in both directions: a field added or renamed
        /// without a doc update fails, and a documented field the output no
        /// longer has fails too. Scalar values in the doc are illustrative.
        #[test]
        fn index_status_shape_is_documented_and_in_sync() {
            let doc = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/protocol.md"),
            )
            .expect("read docs/protocol.md");
            let section = doc
                .split("\n### ")
                .find(|section| section.starts_with("`index_status` shape"))
                .expect("docs/protocol.md must keep a `### `index_status` shape` section");
            let fenced = section
                .split("```")
                .nth(1)
                .expect("the section must open with a fenced ```json skeleton");
            let fenced = fenced.strip_prefix("json").unwrap_or(fenced).trim();
            let documented = serde_json::from_str::<Value>(fenced)
                .expect("the documented skeleton must be valid JSON");

            // A situation in which every conditional key is present.
            let mut s = Situation::new(Some(json!({
                "state": "failed", "job_id": "crawl-4", "failures": 2,
                "window": "Mail is not running", "processed": 0, "found": 0,
                "updated_at": rfc3339(NOW - 4 * MINUTE), "mail_completed_at": NOW - 62 * MINUTE,
                "mail_disk": "no_access", "mail_disk_at_ms": NOW - 5 * MINUTE,
                "mirrors": record(&[
                    ("calendar", entry(true, None)),
                    ("reminders", entry(false, Some("needs_permission"))),
                    ("contacts", entry(true, None)),
                    ("notes", entry(true, None)),
                    ("messages", entry(false, Some("full_disk_access"))),
                ]),
            })));
            s.stats = stats(&[
                ("mail", 48_210),
                ("calendar", 812),
                ("reminders", 37),
                ("contacts", 402),
                ("notes", 291),
            ]);
            s.agent = agent(State::Running, true, 4242);
            s.beat = Some(beat(NOW - 20_000, true));
            s.jobs = json!({
                "jobs": [{ "job_id": "bulk-1733700000", "state": "done", "processed": 12, "found": 0, "kind": "bulk" }],
                "pending_batches": 1,
            });
            s.staged = 1;
            s.last_errors = vec!["auto-ingest: boom".to_string()];
            s.purge_scopes.push(bite_index::PurgeScope {
                app: Some("mail".to_string()),
                container: Some("Archive".to_string()),
                recorded_ms: Some(1_733_600_000_000),
            });
            // Bodies left out by a remembered `index rebuild --no-body`.
            s.no_body = true;
            // Rebuilt ten days ago: shown, and the hint names what a person can
            // act on before it.
            s.rebuilt = Some(Rebuilt {
                at_ms: NOW - 10 * DAY,
                kept_as: Some(format!("index.lance.corrupt-{}", NOW - 10 * DAY)),
                kept: vec![format!("index.lance.corrupt-{}", NOW - 10 * DAY)],
            });
            let live = s.status();
            assert!(
                live.get("last_crawl").is_some(),
                "the sample must show a last crawl"
            );
            assert!(live.get("hint").is_some(), "the sample must show a hint");
            assert_eq!(live["hint"], "Reminders did not sync in the last pass: access was refused or the read failed, so `bite doctor --fix` opens the settings pane to grant it");

            fn assert_same_keys(path: &str, doc: &Value, live: &Value) {
                let (Some(doc_obj), Some(live_obj)) = (doc.as_object(), live.as_object()) else {
                    assert!(
                        doc.as_object().is_none(),
                        "{path}: documented as an object but the output has {live:?} — update docs/protocol.md"
                    );
                    return;
                };
                let mut doc_keys: Vec<&String> = doc_obj.keys().collect();
                let mut live_keys: Vec<&String> = live_obj.keys().collect();
                doc_keys.sort();
                live_keys.sort();
                assert_eq!(
                    doc_keys, live_keys,
                    "{path}: docs/protocol.md `index_status` skeleton and the output disagree — documented {doc_keys:?} vs emitted {live_keys:?} (update both sides together)"
                );
                for (key, doc_val) in doc_obj {
                    let live_val = &live_obj[key];
                    let child = format!("{path}.{key}");
                    match (doc_val, live_val) {
                        (Value::Array(doc_items), Value::Array(live_items)) => {
                            // the doc shows one item of each list; the output
                            // may have more, or none
                            match (doc_items.first(), live_items.first()) {
                                (Some(doc_first), Some(live_first)) => {
                                    assert_same_keys(&child, doc_first, live_first)
                                }
                                (Some(_), None) => {
                                    let live_type = doc_items.len();
                                    assert_eq!(live_type, 1, "{child}: documented with one item, the output has none here")
                                }
                                (None, _) => {}
                            }
                        }
                        _ => assert_same_keys(&child, doc_val, live_val),
                    }
                }
            }
            assert_same_keys("index_status", &documented, &live);
        }
    }

    #[test]
    fn staged_batch_count_scans_top_level_only() {
        let base = tempfile::Builder::new()
            .prefix("bite-test-staging-")
            .tempdir()
            .unwrap();
        let base = base.path();
        let quarantine = base.join("quarantine");
        std::fs::create_dir_all(&quarantine).unwrap();
        // no files yet
        assert_eq!(staged_batch_count_in(base), 0);
        // three top-level batches
        for name in ["a-0.jsonl", "a-1.jsonl", "b-0.jsonl"] {
            std::fs::write(base.join(name), b"{}\n").unwrap();
        }
        // non-jsonl and tmp files don't count
        std::fs::write(base.join("a-0.jsonl.tmp"), b"").unwrap();
        std::fs::write(base.join("notes.txt"), b"").unwrap();
        // quarantine is a subdir: its jsonl files must NOT count here
        std::fs::write(quarantine.join("poison.jsonl"), b"garbage").unwrap();
        assert_eq!(staged_batch_count_in(base), 3);
        // empty subdirectories with jsonl-ish names don't fool the scan
        std::fs::create_dir_all(base.join("weird.jsonl")).unwrap();
        assert_eq!(staged_batch_count_in(base), 3, "directories must not count");
    }

    /// A data dir with a store in it (`index.lance`, holding `marker`),
    /// for the rebuild's steps.
    fn data_with_store() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let root = tempfile::Builder::new()
            .prefix("bite-test-rebuild-")
            .tempdir()
            .unwrap();
        let data = root.path().to_path_buf();
        let store = data.join("index.lance");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("marker"), b"the old store").unwrap();
        (root, data, store)
    }

    fn record_in(data: &std::path::Path) -> Option<Value> {
        std::fs::read(data.join(REBUILT_FILE))
            .ok()
            .map(|bytes| serde_json::from_slice(&bytes).expect("JSON"))
    }

    fn old_store_in_place(store: &std::path::Path) -> bool {
        std::fs::read(store.join("marker")).ok().as_deref() == Some(&b"the old store"[..])
    }

    /// int-gmrvvh#ac4: a rebuild that fails at any of its steps leaves no
    /// half of it done: either the store is where it was and the record as
    /// it was, or the store is moved and the record says so. A record that
    /// is missing while the store is moved would leave the crawl state's
    /// watermark in place over an empty store, read as complete.
    #[test]
    fn a_rebuild_that_fails_at_any_step_leaves_nothing_half_done() {
        const AT: u64 = 1_791_566_600_000;
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);
        let make_empty = |store: std::path::PathBuf| {
            move || std::fs::create_dir(&store).map_err(|e| e.to_string())
        };

        // 1. the record cannot be written: nothing is moved
        let (_root, data, store) = data_with_store();
        std::fs::create_dir(data.join(REBUILT_FILE)).unwrap();
        let err = rebuild_store(&data, &store, AT, rename, make_empty(store.clone()))
            .expect_err("no record, no rebuild");
        assert!(err.contains("cannot record the rebuild"), "{err}");
        assert!(old_store_in_place(&store));
        assert!(corrupt_stores_in(&data).is_empty());

        // 2. the store cannot be moved: the record is put back as it was
        let (_root, data, store) = data_with_store();
        let previous = json!({
            "at_ms": AT - 30 * 86_400_000_u64,
            "kept_as": format!("index.lance.corrupt-{}", AT - 30 * 86_400_000_u64),
            "crawl_state_cleared": true,
        });
        std::fs::write(
            data.join(REBUILT_FILE),
            serde_json::to_vec(&previous).unwrap(),
        )
        .unwrap();
        let refuse = |_: &std::path::Path, _: &std::path::Path| {
            Err(std::io::Error::other("the folder refused"))
        };
        let err = rebuild_store(&data, &store, AT, refuse, make_empty(store.clone()))
            .expect_err("not moved");
        assert!(err.contains("cannot move the index store aside"), "{err}");
        assert!(old_store_in_place(&store));
        assert_eq!(
            record_in(&data),
            Some(previous.clone()),
            "the record as it was"
        );
        // ... and with no record before, none after
        std::fs::remove_file(data.join(REBUILT_FILE)).unwrap();
        rebuild_store(&data, &store, AT, refuse, make_empty(store.clone())).unwrap_err();
        assert_eq!(record_in(&data), None);

        // 3. the empty store cannot be opened, and made no folder: the old
        // store is put back, and the record with it
        let (_root, data, store) = data_with_store();
        let err = rebuild_store(&data, &store, AT, rename, || Err("no runtime".to_string()))
            .expect_err("no empty store");
        assert!(err.contains("the old one was put back"), "{err}");
        assert!(old_store_in_place(&store));
        assert!(corrupt_stores_in(&data).is_empty());
        assert_eq!(record_in(&data), None);
        // ... nor an empty folder it made, which goes first
        let made = store.clone();
        let err = rebuild_store(&data, &store, AT, rename, move || {
            std::fs::create_dir(&made).unwrap();
            Err("no table".to_string())
        })
        .expect_err("no empty store");
        assert!(err.contains("the old one was put back"), "{err}");
        assert!(old_store_in_place(&store));
        assert_eq!(record_in(&data), None);

        // 4. the open failed after writing into the new folder: the old
        // store cannot go back, so the rebuild stands, recorded as done
        let (_root, data, store) = data_with_store();
        let made = store.clone();
        let err = rebuild_store(&data, &store, AT, rename, move || {
            std::fs::create_dir(&made).unwrap();
            std::fs::write(made.join("half"), b"").unwrap();
            Err("cut short".to_string())
        })
        .expect_err("no empty store");
        let kept_as = format!("{CORRUPT_STORE_PREFIX}{AT}");
        assert!(err.contains(&format!("kept as `{kept_as}`")), "{err}");
        assert!(old_store_in_place(&data.join(&kept_as)));
        assert_eq!(
            record_in(&data),
            Some(json!({ "at_ms": AT, "kept_as": kept_as, "crawl_state_cleared": false }))
        );

        // 5. every step done: moved, opened, recorded with no `pending`
        let (_root, data, store) = data_with_store();
        std::fs::create_dir(data.join(&kept_as)).unwrap(); // a name taken
        let done =
            rebuild_store(&data, &store, AT, rename, make_empty(store.clone())).expect("rebuilt");
        let kept_as = format!("{CORRUPT_STORE_PREFIX}{}", AT + 1);
        assert_eq!(
            done,
            StoreCheck::Rebuilt {
                kept_as: kept_as.clone()
            }
        );
        assert!(old_store_in_place(&data.join(&kept_as)));
        assert!(store.is_dir() && !store.join("marker").exists());
        assert_eq!(
            record_in(&data),
            Some(json!({ "at_ms": AT, "kept_as": kept_as, "crawl_state_cleared": false }))
        );
    }

    /// int-gmrvvh#ac4: the store's writer lock moves with its folder, so a
    /// store whose lock a writer holds (here another thread, which takes it
    /// as a `bite mcp` server would) is not moved: `Busy`, and nothing
    /// touched. The rebuild holds the lock itself until the rename is done.
    #[test]
    fn a_rebuild_leaves_a_store_whose_writer_lock_is_held() {
        let (_root, data, store) = data_with_store();
        let (taken_tx, taken_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let store = store.clone();
            std::thread::spawn(move || {
                let guard = bite_index::lock_store_writer(&store).expect("the lock");
                taken_tx.send(()).unwrap();
                release_rx.recv().ok();
                drop(guard);
            })
        };
        taken_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the holder took the lock");
        let opened = std::cell::Cell::new(false);
        let check = rebuild_store(
            &data,
            &store,
            1,
            |from, to| std::fs::rename(from, to),
            || {
                opened.set(true);
                Ok(())
            },
        )
        .expect("no error");
        assert_eq!(check, StoreCheck::Busy);
        assert!(!opened.get());
        assert!(old_store_in_place(&store));
        assert!(corrupt_stores_in(&data).is_empty());
        assert_eq!(record_in(&data), None);
        release_tx.send(()).unwrap();
        holder.join().unwrap();

        // Let go: the rebuild takes the lock, and the rename happens under it.
        let check = rebuild_store(
            &data,
            &store,
            1,
            |from, to| {
                assert!(
                    matches!(
                        bite_index::lock_store_writer(from),
                        Err(bite_index::LockError::Busy)
                    ),
                    "the lock is held through the rename"
                );
                std::fs::rename(from, to)
            },
            || std::fs::create_dir(&store).map_err(|e| e.to_string()),
        )
        .expect("rebuilt");
        assert!(matches!(check, StoreCheck::Rebuilt { .. }), "{check:?}");
    }

    /// int-gmrvvh#ac4: a rebuild a daemon was killed in the middle of is
    /// finished when the store was moved, and undone (the record it
    /// replaced put back) when it was not.
    #[test]
    fn a_pending_rebuild_is_finished_or_undone_by_what_is_on_disk() {
        let (_root, data, _store) = data_with_store();
        let previous =
            json!({ "at_ms": 5, "kept_as": "index.lance.corrupt-5", "crawl_state_cleared": true });
        let pending = |kept_as: &str, previous: &Value| {
            json!({
                "at_ms": 9, "kept_as": kept_as, "crawl_state_cleared": false,
                "pending": true, "previous": previous,
            })
        };
        let write = |record: &Value| {
            std::fs::write(data.join(REBUILT_FILE), serde_json::to_vec(record).unwrap()).unwrap()
        };
        // Pending records are no rebuild to the status or the crawl state.
        write(&pending("index.lance.corrupt-9", &previous));
        assert_eq!(read_rebuilt_done(&data), None);
        // Not moved: the record it replaced comes back.
        settle_pending_rebuild(&data);
        assert_eq!(record_in(&data), Some(previous.clone()));
        // Not moved, with none before it: no record.
        write(&pending("index.lance.corrupt-9", &Value::Null));
        settle_pending_rebuild(&data);
        assert_eq!(record_in(&data), None);
        // Moved: the rebuild stands.
        std::fs::create_dir(data.join("index.lance.corrupt-9")).unwrap();
        write(&pending("index.lance.corrupt-9", &previous));
        settle_pending_rebuild(&data);
        let done =
            json!({ "at_ms": 9, "kept_as": "index.lance.corrupt-9", "crawl_state_cleared": false });
        assert_eq!(record_in(&data), Some(done.clone()));
        assert_eq!(read_rebuilt_done(&data), Some(done.clone()));
        // A record that is done is left as it is.
        settle_pending_rebuild(&data);
        assert_eq!(record_in(&data), Some(done));
    }

    /// int-gmrvvh#ac4: at most one rebuild in six hours, by the record's
    /// stamp; one ahead of the clock counts as now.
    #[test]
    fn a_rebuild_is_recent_for_six_hours_and_a_stamp_ahead_counts_as_now() {
        const NOW: u64 = 1_791_566_600_000;
        let at = |at_ms: u64| json!({ "at_ms": at_ms });
        assert!(!rebuilt_recently(None, NOW));
        assert!(!rebuilt_recently(Some(&json!({})), NOW), "no stamp");
        assert!(rebuilt_recently(Some(&at(NOW)), NOW));
        assert!(rebuilt_recently(Some(&at(NOW - REBUILD_EVERY_MS + 1)), NOW));
        assert!(!rebuilt_recently(Some(&at(NOW - REBUILD_EVERY_MS)), NOW));
        assert!(!rebuilt_recently(Some(&at(0)), NOW));
        assert!(
            rebuilt_recently(Some(&at(NOW + 86_400_000)), NOW),
            "ahead of the clock"
        );
    }
}
