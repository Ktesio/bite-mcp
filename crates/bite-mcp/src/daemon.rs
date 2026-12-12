//! The resident indexer. `bite daemon run` keeps the entity index current
//! with no MCP client open and no command run: one tick reads the on-disk
//! crawl state and the crawler's liveness, decides, starts a crawl the way
//! `index rebuild` does, ingests staged batches and writes a heartbeat.
//!
//! Everything that decides is a pure function of what a tick read, so the
//! rules are table-tested with no process, clock or data dir. `run` is
//! the loop `bite daemon run` drives them with, and `bite index status`
//! reads the heartbeat a tick leaves.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use bite_core::error::cli_error;
use bite_core::BiteError;
use serde_json::{json, Value};

/// Gap between ticks.
pub const TICK_MS: u64 = 60_000;

/// How old the last completed crawl may be before a tick starts a delta
/// crawl. The last of the gates a crawl passes; see `crawl_due`.
pub const CRAWL_DUE_MS: u64 = 15 * 60_000;

/// The least time between the crawl state's last word and the next crawl.
/// With no crawler alive that spacing is also the whole of a cancel's
/// hold: one crawl interval, counted from the cancel.
pub const CANCEL_HOLD_MS: u64 = CRAWL_DUE_MS;

/// Consecutive crawl failures after which a crawl is no longer started
/// eagerly. One number with the lazy spawn in `index::auto_refresh_if_stale`,
/// which retries a failed crawl below it and not at it.
pub const MAX_EAGER_FAILURES: u64 = 5;

/// How long a crawl blocked because Mail is closed waits before the next
/// probe (dec-5012a0): Mail may be opened at any moment, and the probe asks
/// nothing of it.
pub const MAIL_NOT_RUNNING_HOLD_MS: u64 = 2 * 60_000;

/// How long a crawl blocked on a missing permission waits before the next
/// probe: a person is in Settings.
pub const NEEDS_PERMISSION_HOLD_MS: u64 = 5 * 60_000;

/// How long a crawl blocked for any other reason, or for none it names,
/// waits before the next probe: the crawl interval.
pub const BLOCKED_HOLD_MS: u64 = CRAWL_DUE_MS;

/// The hold of a `blocked` crawl state by its `reason` (dec-5012a0): the
/// spacing after the state's last word and after the daemon's own start.
/// One pure function, so a tick, `indexer.next` and the lazy path cannot
/// disagree.
pub fn blocked_hold_ms(reason: Option<&str>) -> u64 {
    match reason {
        Some("mail_not_running") => MAIL_NOT_RUNNING_HOLD_MS,
        Some("needs_permission") => NEEDS_PERMISSION_HOLD_MS,
        _ => BLOCKED_HOLD_MS,
    }
}

/// What one tick read before deciding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickInput<'a> {
    /// `state` of `crawl-state.json`: one of the worker's states (running,
    /// done, failed, cancelled, waiting_mail, blocked), `never_run` when there is
    /// no crawl state, or `unknown` when the file cannot be read or
    /// parsed, or names no state. `unknown` never starts a crawl.
    pub crawl_state: &'a str,
    /// The state's `job_id` is a bulk job's (`bulk-*`). Bulk workers share
    /// the crawl state's writer: their timestamp holds the spacing like
    /// any other (Mail is busy with them) but dates no crawl attempt, so
    /// it never anchors the failure backoff.
    pub bulk_job: bool,
    /// A live `bite-crawl` owns the pidfile.
    pub crawler_alive: bool,
    /// The crawl state's `mail_completed_at`: when a crawl last completed.
    pub last_completed_ms: Option<u64>,
    /// The Mail backfill has not reached the 365-day horizon yet
    /// (`backfill_pending`, dec-0s3jhm): the next crawl has windows left to
    /// walk, so the watermark does not hold it.
    pub backfill_pending: bool,
    /// The crawl state's `updated_at`, as epoch ms.
    pub updated_at_ms: Option<u64>,
    pub now_ms: u64,
    /// The crawl state's consecutive-failure counter, with any attempt the
    /// caller saw end without writing a terminal state, as
    /// `failures_for_gating` counts them: before any daemon has started a
    /// crawl on this install, the crawl state's own counter is left out.
    pub failures: u64,
    /// The most a failing crawl is left alone: `auto_refresh_hours`, so one
    /// setting governs the lazy path and this one.
    pub failure_backoff_ms: u64,
    /// Top-level staged batches waiting for ingest.
    pub staged: usize,
    /// When this process last started a crawl, if it did: its own memory,
    /// or the stamp the heartbeat before it left. A worker that dies
    /// before writing any state leaves the crawl state untouched, so the
    /// attempt is remembered somewhere else than there.
    pub last_spawn_ms: Option<u64>,
    /// The `reason` token of a `blocked` crawl state (`needs_permission`,
    /// `mail_not_running`, ...); None for any other state, and for a block
    /// that names no reason a token can carry.
    pub blocked_reason: Option<&'a str>,
    /// When a probe last found access granted (`access-granted` in the data
    /// dir, written by `record_access_granted`). A stamp at or after a
    /// block's last word lifts it: the next tick starts a normal crawl.
    pub access_granted_ms: Option<u64>,
}

/// What the tick does about what it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickPlan {
    pub spawn: bool,
    pub ingest: bool,
}

/// The tick's decision. A live crawler is never spawned beside; whatever
/// it stages is ingested while it runs. With no crawler alive, a crawl is
/// started when one is due (see `crawl_due`). A `blocked` crawl state is a
/// wait for a person, not a failure: its crawl start is the re-probe, held
/// by `blocked_hold_ms` for its reason, never by the failure backoff or the
/// watermark, and lifted at once by an access granted after it.
pub fn decide(input: &TickInput) -> TickPlan {
    let ingest = input.staged > 0;
    if input.crawler_alive {
        return TickPlan {
            spawn: false,
            ingest,
        };
    }
    TickPlan {
        spawn: crawl_due(input),
        ingest,
    }
}

/// Which gate holds a crawl back, and names the moment it lets it start.
/// `bite index status` reports it as `indexer.next.held_by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    /// The crawl state's last word is younger than one interval.
    Spacing,
    /// This daemon started a crawl inside the interval.
    OwnStart,
    /// A failing crawl is left alone.
    Backoff,
    /// The last completed crawl is younger than the interval.
    Watermark,
}

/// When a tick with no crawler alive may start a crawl. The same reading
/// a tick makes, for `bite index status` to report what comes next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrawlDue {
    /// Every gate has let it: the next tick starts one.
    Now,
    /// The gates that still hold let it at `at_ms`; `gate` is the one
    /// that holds it longest.
    At { at_ms: u64, gate: Gate },
    /// The crawl state cannot be read, and no tick starts a crawl while
    /// it is. After one interval of that the daemon moves it aside itself
    /// (`unreadable_action`), and the next tick reads `never_run`.
    Never,
}

/// Whether no crawler being alive calls for starting one: the moment
/// `crawl_due_at` names has come.
fn crawl_due(input: &TickInput) -> bool {
    crawl_due_at(input) == CrawlDue::Now
}

/// When no crawler being alive calls for starting one. Three gates, in
/// order: the crawl state is readable, a whole interval has passed since
/// the crawl state's last word and since this process's last start, and
/// a failing crawl has waited out its backoff. Only then the watermark,
/// and only when the backfill is complete: the watermark gate is for a
/// crawl that has nothing left to do but the delta, and a pending backfill
/// still has windows to walk, one crawl after another (dec-0s3jhm,
/// int-gmrvvh#ac6). The answer is the latest moment a gate that holds
/// names, since a crawl starts only once every gate has let it.
///
/// A `blocked` crawl state waits for a person (dec-5012a0): the spacing
/// and the own-start gate hold for `blocked_hold_ms` of its reason, and
/// nothing else holds it, since a block is no failure and no fresh crawl.
/// An access granted after the block's last word, and not yet tried by
/// this process, lifts it: due now.
pub fn crawl_due_at(input: &TickInput) -> CrawlDue {
    // A state that cannot be read is not "never run": leave Mail alone
    // while it is. A worker mid-write must never lose its file, so it is
    // only moved aside after an interval (`unreadable_action`).
    if input.crawl_state == "unknown" {
        return CrawlDue::Never;
    }
    let updated_at_ms = sane_updated_at(input);
    let blocked = input.crawl_state == "blocked";
    if blocked && block_lifted(input, updated_at_ms) {
        return CrawlDue::Now;
    }
    let (spacing_ms, own_start_ms) = if blocked {
        let hold = blocked_hold_ms(input.blocked_reason);
        (hold, hold)
    } else {
        (CANCEL_HOLD_MS, CRAWL_DUE_MS)
    };
    // What holds the crawl, and until when: the latest so far.
    let mut held: Option<(u64, Gate)> = None;
    // A tie keeps the gate read first: both let go at that moment, and
    // the first is the plainer one to name.
    let mut hold = |at_ms: u64, gate: Gate| {
        if held.is_none_or(|(at, _)| at_ms > at) {
            held = Some((at_ms, gate));
        }
    };
    let due = |held: Option<(u64, Gate)>| match held {
        Some((at_ms, gate)) => CrawlDue::At { at_ms, gate },
        None => CrawlDue::Now,
    };
    // Spacing: a crawl starts only once the crawl state is a whole
    // interval old, so a crawl that fails at once is not retried on every
    // tick, and a cancel holds for that interval whatever came before it.
    if !elapsed(input.now_ms, updated_at_ms, spacing_ms) {
        hold(updated_at_ms.unwrap_or(0) + spacing_ms, Gate::Spacing);
    }
    // The lazy path's cooldown, from this process's own last start: a
    // worker that dies before writing any state leaves the crawl state as
    // it was, so only this gate spaces the next attempt.
    if let Some(started) = input.last_spawn_ms {
        if !elapsed(input.now_ms, Some(started), own_start_ms) {
            hold(started + own_start_ms, Gate::OwnStart);
        }
    }
    // A block is a person's to fix, not a failing crawl: `failures` is
    // left as it was, and neither the backoff nor the watermark holds the
    // next probe.
    if blocked {
        return due(held);
    }
    // A cancel is never held for the failure backoff: the spacing above is
    // its whole hold.
    if input.failures >= MAX_EAGER_FAILURES && input.crawl_state != "cancelled" {
        // Counted from whichever is later, this process's last start or
        // the last failure in the state: another process may have failed
        // since. A bulk job's timestamp dates no crawl, and a state with
        // nothing to count from dates nothing: one try, which the spacing
        // above bounds.
        let counted_from = match (input.last_spawn_ms, updated_at_ms) {
            (Some(started), Some(stamp)) if !input.bulk_job => Some(started.max(stamp)),
            (Some(started), _) => Some(started),
            (None, Some(stamp)) if !input.bulk_job => Some(stamp),
            _ => return due(held),
        };
        let backoff = backoff_ms(input.failures, input.failure_backoff_ms);
        if !elapsed(input.now_ms, counted_from, backoff) {
            hold(counted_from.unwrap_or(0) + backoff, Gate::Backoff);
        }
        // Past the backoff a crawl starts: the watermark is for crawls that
        // are not failing, and a failing one has no watermark to wait for.
        return due(held);
    }
    // A pending backfill is not held by the watermark: the spacing and the
    // own start above space its crawls like any other.
    if input.backfill_pending {
        return due(held);
    }
    if let Some(at_ms) = watermark_due_at(input.now_ms, input.last_completed_ms) {
        hold(at_ms, Gate::Watermark);
    }
    due(held)
}

/// The crawl state's `updated_at`, unless a clock that was wrong wrote it.
/// A stamp further ahead than the longest backoff was: holding until the
/// clock reaches it could be forever, so it counts as nothing recorded. A
/// nearer one holds (a cancel survives a clock that stepped back).
fn sane_updated_at(input: &TickInput) -> Option<u64> {
    input
        .updated_at_ms
        .filter(|at| *at <= input.now_ms.saturating_add(input.failure_backoff_ms))
}

/// Has an access granted lifted the block? A probe stamp at or after the
/// block's last word (or with no word to compare), no later than now, and
/// not yet tried: a start of this process's own after the stamp has spent
/// it, so a crawl that dies before writing is spaced like any other block
/// instead of started on every tick. A stamp from the future (the clock
/// stepped back since it was written) lifts nothing: a start can never be
/// later than it until the clock gets there, so it would lift the block on
/// every tick, a crawl start each time.
fn block_lifted(input: &TickInput, updated_at_ms: Option<u64>) -> bool {
    let Some(granted) = input.access_granted_ms.filter(|at| *at <= input.now_ms) else {
        return false;
    };
    updated_at_ms.is_none_or(|at| granted >= at)
        && input.last_spawn_ms.is_none_or(|started| started < granted)
}

/// The least time a failing crawl is left alone. Up to the eager bound
/// that is the interval; each further failure doubles it, up to `cap_ms`.
/// An hour of Mail being closed must not cost a day of indexing.
fn backoff_ms(failures: u64, cap_ms: u64) -> u64 {
    let doublings = failures
        .saturating_sub(MAX_EAGER_FAILURES)
        .min(u64::BITS as u64 - 1);
    CRAWL_DUE_MS.saturating_mul(1_u64 << doublings).min(cap_ms)
}

/// Has no daemon started a crawl on this install yet (int-02pcn1)? So it is
/// when there is no heartbeat, or one whose `crawl_started_ms` is null. A
/// heartbeat that cannot be read is passed as none, as `read_heartbeat`
/// gives it. Pure: the tick and `bite index status` both ask it.
pub fn first_try(heartbeat: Option<&Heartbeat>) -> bool {
    heartbeat.is_none_or(|beat| beat.crawl_started_ms.is_none())
}

/// The failure count the gates read (`TickInput::failures`):
/// `seen_failures`, the crawl state's own counter, and `own_failures`, what
/// only the daemon hears of (starts that ended silently, failed installs of
/// the worker). On a first try the crawl state's counter is left out: an
/// older bite may have left it high (0.3.0's 24-hour waits that gave up),
/// and a daemon that has never started a crawl must not wait out a ladder
/// it did not climb. The counter itself is untouched, so a failure of that
/// first crawl counts on from it, and a crawl that ends well resets it.
/// Pure.
pub fn failures_for_gating(seen_failures: u64, own_failures: u64, first_try: bool) -> u64 {
    if first_try {
        own_failures
    } else {
        seen_failures.saturating_add(own_failures)
    }
}

/// Whether the last completed crawl is old enough, or absent, to crawl
/// again.
fn watermark_due(now_ms: u64, watermark_ms: Option<u64>) -> bool {
    watermark_due_at(now_ms, watermark_ms).is_none()
}

/// When the watermark gate lets a crawl start, if it holds it: one
/// interval after the watermark. A watermark further ahead than one
/// interval was written by a wrong clock and counts as nothing recorded;
/// one a little ahead (a clock step) is never due, and lets go one
/// interval after its stamp.
fn watermark_due_at(now_ms: u64, watermark_ms: Option<u64>) -> Option<u64> {
    match watermark_ms {
        None => None,
        Some(watermark) if watermark > now_ms.saturating_add(CRAWL_DUE_MS) => None,
        Some(watermark) if now_ms.saturating_sub(watermark) >= CRAWL_DUE_MS => None,
        Some(watermark) => Some(watermark.saturating_add(CRAWL_DUE_MS)),
    }
}

/// Is the last completed crawl within the refresh interval of now? What
/// `coverage.mail.synced` and `coverage.complete` read (see `dec-d5nwnj`):
/// the inverse of the watermark gate letting a crawl start.
pub fn watermark_fresh(now_ms: u64, watermark_ms: Option<u64>) -> bool {
    !watermark_due(now_ms, watermark_ms)
}

/// `now - then >= span` for a hold or a spacing, with no `then` (nothing
/// recorded) always elapsed. A stamp ahead of now, however far, has not
/// elapsed: the clock stepped back, and a hold keeps holding.
fn elapsed(now_ms: u64, then_ms: Option<u64>, span_ms: u64) -> bool {
    match then_ms {
        None => true,
        Some(then) => now_ms.saturating_sub(then) >= span_ms,
    }
}

/// What one tick did, the heaviest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Started a crawl.
    Spawned,
    /// Ingested staged batches.
    Ingested,
    /// Watched a live crawl; nothing else to do.
    Waited,
    /// Nothing to do.
    None,
    /// An action this build does not know, written by a newer daemon.
    /// Read in place, so an upgrade never hides the heartbeat from an
    /// older reader.
    #[serde(other)]
    Other,
}

/// The last tick, as `bite index status` reads it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Heartbeat {
    pub last_tick_ms: u64,
    pub action: Action,
    /// The daemon process that ticked.
    pub pid: u32,
    pub version: String,
    /// When a daemon last started a crawl, as far as this heartbeat knows.
    /// A worker that dies before writing any state leaves no other trace
    /// of the attempt, so the next daemon reads it back from here.
    pub crawl_started_ms: Option<u64>,
    /// Crawls that so far ended without writing a terminal state, as far
    /// as this heartbeat knows. Kept here for the same reason: the crawl
    /// state's own counter never hears of them.
    #[serde(default)]
    pub silent_failures: u64,
    /// What the tick did: the crawl pid, the ingest numbers, or the error.
    #[serde(default)]
    pub detail: serde_json::Value,
    /// Whether launchd started this daemon. A daemon someone runs by hand
    /// under a registered login item makes launchd's copy give way every
    /// few seconds, which the status and the doctor name (dec-q12mp5).
    /// Missing in a heartbeat written before this field, which is unknown,
    /// not "by hand": a daemon from before an upgrade may well be
    /// launchd's, and naming it as run by hand would send a person to
    /// uninstall a healthy install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_launchd: Option<bool>,
    /// Installs of the crawl worker in a row that ended with no worker this
    /// bite builds (dec-2bv5fr). They count on the failure ladder and space
    /// the next install; one that succeeds resets it. Missing in a
    /// heartbeat written before the field: none. Left out when none, so a
    /// healthy heartbeat reads as it did before the field.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub install_failures: u64,
    /// When the last of those failures was seen, which the next install
    /// attempt waits out its hold from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_last_ms: Option<u64>,
    /// When a daemon first saw the crawl state unreadable, while it still
    /// is (dec-bj7vt1): a restart keeps counting from there, so a daemon
    /// relaunched every few minutes still moves the file aside after one
    /// interval. Left out while the crawl state reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable_since_ms: Option<u64>,
}

/// Leave a count of nothing out of the heartbeat.
fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// Whether launchd started this daemon, read once when it starts (see
/// `started_by_launchd`).
static BY_LAUNCHD: AtomicBool = AtomicBool::new(false);

/// Was this daemon started by launchd? Read as the daemon starts, and
/// never later: launchd hands a daemon it started to pid 1 when the
/// session's parent goes, so a daemon run from a terminal whose window
/// closed would read as launchd's. launchd names the service it started
/// in `XPC_SERVICE_NAME`; any other value there was inherited from the
/// app that started the terminal, so only the agent's own label counts.
pub fn started_by_launchd() -> bool {
    // SAFETY: `getppid` reads one value the kernel keeps and cannot fail.
    let parent = unsafe { libc::getppid() };
    let parent = u32::try_from(parent).unwrap_or(0);
    started_by_launchd_from(parent, std::env::var_os("XPC_SERVICE_NAME").as_deref())
}

/// The rule itself: launchd is the parent, or launchd named this process
/// as the agent's service.
pub fn started_by_launchd_from(parent_pid: u32, service_name: Option<&std::ffi::OsStr>) -> bool {
    parent_pid == 1 || service_name == Some(crate::login_item::LABEL.as_ref())
}

/// What a daemon that is alive is doing, the one word `indexer.state`
/// says for it (see `daemon_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonState {
    /// Ticking, with nothing to do until a crawl is due.
    Idle,
    /// A crawl it watches is alive.
    Running,
    /// No crawl gets through until a person acts; the hint says what to do.
    Blocked,
    /// Crawls keep failing, and each try waits longer.
    Backoff,
}

/// The daemon's state from what its next tick would read. Pure: the
/// status and the daemon share it, so they cannot disagree. Blocked comes
/// first, since a person is needed there whatever else is true: a crawl
/// state that cannot be read (no tick starts a crawl while it is), one
/// the permissions part marked `blocked` (until an access granted after it
/// lifts it: then the next tick crawls, as `indexer.next` says, and the
/// daemon is idle until it does), one a dead crawl left `waiting_mail` (the
/// next crawl would wait again), or a last tick that could not do what it
/// decided. A crawler that is alive and waiting is a wait, not a block:
/// `crawl.state` says `waiting_mail`.
pub fn daemon_state(input: &TickInput, tick_failed: bool) -> DaemonState {
    if input.crawler_alive {
        return DaemonState::Running;
    }
    let blocked = input.crawl_state == "blocked" && !block_lifted(input, sane_updated_at(input));
    if tick_failed
        || crawl_due_at(input) == CrawlDue::Never
        || blocked
        || input.crawl_state == "waiting_mail"
    {
        return DaemonState::Blocked;
    }
    if input.failures >= MAX_EAGER_FAILURES && input.crawl_state != "cancelled" {
        return DaemonState::Backoff;
    }
    DaemonState::Idle
}

/// `indexer.next`: what the daemon does next, from the reading a tick
/// makes. A live crawler is watched; otherwise a crawl starts when the
/// gates let it, and `held_by` names the gate that holds it longest.
/// Nothing starts while the crawl state cannot be read: `wait`, for a
/// person. Pure.
pub fn next_json(input: &TickInput, now_ms: u64) -> Value {
    if input.crawler_alive {
        return json!({ "action": "watch", "at_ms": null, "in_ms": null, "held_by": null });
    }
    match crawl_due_at(input) {
        CrawlDue::Never => nothing_scheduled(),
        CrawlDue::Now => json!({
            "action": "crawl", "at_ms": now_ms, "in_ms": 0, "held_by": null,
        }),
        CrawlDue::At { at_ms, gate } => json!({
            "action": "crawl",
            "at_ms": at_ms,
            "in_ms": at_ms.saturating_sub(now_ms),
            "held_by": gate,
        }),
    }
}

/// `indexer.next` when nothing is scheduled: no daemon is alive to do
/// anything, or none may start until a person acts. The hint says what.
pub fn nothing_scheduled() -> Value {
    json!({ "action": "wait", "at_ms": null, "in_ms": null, "held_by": null })
}

pub fn heartbeat_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join("indexer-state.json")
}

/// Replace the heartbeat so a reader or a kill never sees a half-written
/// file: through `write_private`, which writes a unique 0600 temporary in
/// the same directory, syncs it and renames it over the destination, and
/// removes the temporary when anything fails.
pub fn write_heartbeat(beat: &Heartbeat) -> std::io::Result<()> {
    write_heartbeat_to(&heartbeat_path(), beat)
}

/// `write_heartbeat` into any path, so the write itself is testable
/// without the data dir.
fn write_heartbeat_to(path: &std::path::Path, beat: &Heartbeat) -> std::io::Result<()> {
    bite_core::fsops::write_private(path, &serde_json::to_vec(beat)?)
}

/// The most a state file bite itself writes can be: a crawl state or a
/// heartbeat is a few hundred bytes.
const STATE_FILE_MAX_BYTES: u64 = 1 << 20;

/// Read a small state file: a plain file, not a link, of a sane size.
/// Anything else (a link to a device or a pipe, a file someone filled) is
/// an `InvalidData` error and is read no further, so a status that reads
/// it cannot block or spend the memory.
pub fn read_state_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > STATE_FILE_MAX_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a plain state file of a sane size",
        ));
    }
    std::fs::read(path)
}

/// The heartbeat at `path`, when there is a readable one.
pub fn read_heartbeat(path: &std::path::Path) -> Option<Heartbeat> {
    serde_json::from_slice(&read_state_file(path).ok()?).ok()
}

/// Where a probe that found access granted leaves its stamp: the data dir's
/// `access-granted`. A tick reads it, and a stamp at or after a block's
/// last word lifts the block (see `crawl_due_at`).
pub fn access_granted_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join("access-granted")
}

/// Record that a probe found access granted, now: best effort, through the
/// same private writer as the heartbeat. A stamp that cannot be written
/// only costs the wait for the block's own hold. `bite daemon probe` calls
/// it when it finds access granted.
pub fn record_access_granted() {
    let _ = write_access_granted_to(&access_granted_path(), crate::index::now_ms());
}

/// The stamp itself, into any path, so the write is testable without the
/// data dir: `{"at_ms": <epoch ms>}`.
fn write_access_granted_to(path: &std::path::Path, at_ms: u64) -> std::io::Result<()> {
    bite_core::fsops::write_private(path, &serde_json::to_vec(&json!({ "at_ms": at_ms }))?)
}

/// When a probe last found access granted, read from `path` as a plain
/// file of a sane size (never through a link); None when there is no
/// readable stamp.
pub fn read_access_granted(path: &std::path::Path) -> Option<u64> {
    let stamp: Value = serde_json::from_slice(&read_state_file(path).ok()?).ok()?;
    stamp.get("at_ms").and_then(Value::as_u64)
}

/// The crawl-start stamp a daemon may inherit from `beat`, read on the
/// clock as it is now (see `own_start_on_clock`).
pub fn trusted_crawl_started(beat: &Heartbeat, now_ms: u64) -> Option<u64> {
    own_start_on_clock(beat.crawl_started_ms, now_ms)
}

/// A daemon's own crawl-start stamp, read against the clock as it is now:
/// the wrong-clock rule `crawl_due_at` applies to the other stamps
/// (dec-cr94ew, dec-1gx129). A stamp further than one interval ahead of
/// now was written by a clock that was ahead, and holding until the clock
/// reached it could be forever: it counts as nothing recorded. A nearer
/// one (the clock stepped back since the start) is read as now, so it
/// holds one interval from here and no more, where the stamp itself would
/// hold until the clock had caught up with it and an interval after that.
/// A stamp at or behind now is what it says. Pure.
pub fn own_start_on_clock(started_ms: Option<u64>, now_ms: u64) -> Option<u64> {
    started_ms
        .filter(|started| *started <= now_ms.saturating_add(CRAWL_DUE_MS))
        .map(|started| started.min(now_ms))
}

/// The one word for what a tick did, the heaviest first.
pub fn action_of(crawl_started: bool, batches_ingested: usize, crawler_alive: bool) -> Action {
    if crawl_started {
        Action::Spawned
    } else if batches_ingested > 0 {
        Action::Ingested
    } else if crawler_alive {
        Action::Waited
    } else {
        Action::None
    }
}

/// The heartbeat's part of `indexer` in `bite index status`: its fields,
/// its age and whether the daemon that wrote it is still up. Pure; the
/// caller probes. Every key is always there, so a reader sees one shape;
/// `status_json` adds what it knows of the login item and of what the
/// daemon does next.
pub fn indexer_json(beat: &Heartbeat, alive: bool, now_ms: u64) -> serde_json::Value {
    use serde_json::json;

    json!({
        "last_tick_ms": beat.last_tick_ms,
        "age_ms": now_ms.saturating_sub(beat.last_tick_ms),
        "action": beat.action,
        "pid": beat.pid,
        "version": beat.version,
        "crawl_started_ms": beat.crawl_started_ms,
        "silent_failures": beat.silent_failures,
        "detail": beat.detail,
        "alive": alive,
    })
}

/// Is this `ps -o comm=` line the bite binary? The line is the
/// executable's path; only its last component counts, so a path with
/// spaces in it cannot mislead.
pub fn executable_is_bite(comm_line: &str) -> bool {
    comm_line.trim().rsplit('/').next() == Some("bite")
}

/// Do these two `ps` lines belong to the indexer: the bite binary, with
/// `daemon run` as two adjacent arguments? An MCP server runs the same
/// binary, another program's `daemon run` is not this one, and the words
/// apart (`run --bin daemon`) do not count either.
pub fn is_indexer_command(comm_line: &str, args_line: &str) -> bool {
    if !executable_is_bite(comm_line) {
        return false;
    }
    args_line
        .split_whitespace()
        .collect::<Vec<&str>>()
        .windows(2)
        .any(|pair| pair == ["daemon", "run"])
}

/// Absolute `ps` candidates, in preference order: never PATH, the same
/// hardening as the crawl liveness probe.
const PS_CANDIDATES: [&str; 2] = ["/bin/ps", "/usr/bin/ps"];

/// How long a daemon-alive verdict is reused on read paths. The crawl
/// probe's five seconds, for the same reason: status is polled.
const DAEMON_LIVENESS_TTL_MS: u64 = 5_000;

static DAEMON_LIVENESS_CACHE: Mutex<Option<crate::index::LivenessHit>> = Mutex::new(None);

/// Is the daemon process that wrote `pid` still up, and a `bite daemon
/// run`? Fails safe (true) when no probe could run, as the crawl probe
/// does. Uncached: read paths go through `daemon_alive_cached`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn daemon_alive(pid: u32) -> bool {
    live_daemon_pid(pid).is_some()
}

fn live_daemon_pid(pid: u32) -> Option<i32> {
    live_daemon_pid_from(&PS_CANDIDATES, &crate::index::pid_alive, pid)
}

/// `daemon_alive` as the cached verdict takes it: the pid when it is a
/// live indexer, else None. A pid read from disk, so only a real one
/// reaches the probe (`kill -0` on 0 asks about the caller's own process
/// group). When no `ps` candidate could run the answer is the safe one,
/// alive.
fn live_daemon_pid_from(
    ps_candidates: &[&str],
    pid_alive: &dyn Fn(i32) -> bool,
    pid: u32,
) -> Option<i32> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    if !pid_alive(pid) {
        return None;
    }
    let read = |ps: &str, column: &str| {
        std::process::Command::new(ps)
            .args(["-o", column, "-p", &pid.to_string()])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    for ps in ps_candidates {
        let (Some(comm), Some(args)) = (read(ps, "comm="), read(ps, "args=")) else {
            continue;
        };
        return is_indexer_command(&comm, &args).then_some(pid);
    }
    Some(pid)
}

/// Is the daemon that wrote `beat` still up? Cached the way the crawl
/// probe is: the verdict is keyed on the heartbeat it was computed from,
/// so a new tick (a new stamp or pid) is probed at once, and only an
/// alive verdict is kept, so a daemon that died stops being reported
/// alive within one TTL.
pub fn daemon_alive_cached(beat: &Heartbeat) -> bool {
    crate::index::cached_alive_verdict(
        &DAEMON_LIVENESS_CACHE,
        &format!("{}:{}", beat.last_tick_ms, beat.pid),
        crate::index::now_ms(),
        DAEMON_LIVENESS_TTL_MS,
        &mut || live_daemon_pid(beat.pid),
    )
    .is_some()
}

/// Set by the signal handler. Every wait the daemon makes looks at it
/// between sleeps; the long steps of a tick (an ingest, a fold) finish
/// first. On a second signal the handler puts the default disposition
/// back and raises the signal again.
static STOP: AtomicBool = AtomicBool::new(false);

/// The longest a wait sleeps before looking at the stop flag again.
const WAIT_SLICE_MS: u64 = 100;

// Registered by `install_signal_handlers`.
extern "C" fn on_signal(signal: libc::c_int) {
    if STOP.swap(true, Ordering::SeqCst) {
        // Asked for twice: the first ask is not being honoured quickly
        // enough (a long step holds the tick). Put the default back and
        // take the signal again, so a wedged daemon can still be ended.
        // SAFETY: a zeroed `sigaction` is a struct on the stack, and
        // `sigemptyset`, `sigaction` and `raise` are the only calls: all
        // on POSIX's async-signal-safe list (`signal` is not).
        unsafe {
            let mut default: libc::sigaction = std::mem::zeroed();
            default.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&mut default.sa_mask);
            libc::sigaction(signal, &default, std::ptr::null_mut());
            libc::raise(signal);
        }
    }
}

/// Has a stop been asked for?
pub fn stopped() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// SIGTERM and SIGINT ask the daemon to stop. Fails only when the system
/// refuses a handler; the process then keeps the default disposition and
/// dies on the signal, the safe way to fail.
///
/// The handlers are installed with `SA_RESTART`, on purpose: a long system
/// call a tick is in resumes after the signal instead of failing with
/// `EINTR`, which the writes and ingests of a tick rely on. The C
/// library's `signal` leaves that flag to the platform (glibc restarts,
/// Darwin's does not), so this says it itself.
pub fn install_signal_handlers() -> std::io::Result<()> {
    // SAFETY: a zeroed `sigaction` means no flags and an empty mask; every
    // field is then set. `sigaction` changes what two signals do and
    // touches nothing else; -1 is the checked failure path. The handler
    // only touches an atomic and, when asked twice, async-signal-safe
    // calls.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        let handler: extern "C" fn(libc::c_int) = on_signal;
        action.sa_sigaction = handler as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGTERM, libc::SIGINT] {
            if libc::sigaction(signal, &action, std::ptr::null_mut()) == -1 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Sleep `ms` in slices of at most `WAIT_SLICE_MS`, so a stop asked for
/// during one slice is seen at its end. True when a stop has been asked
/// for.
pub fn sleep_unstopped(ms: u64) -> bool {
    let mut left = ms;
    while left > 0 && !stopped() {
        let slice = left.min(WAIT_SLICE_MS);
        std::thread::sleep(std::time::Duration::from_millis(slice));
        left -= slice;
    }
    stopped()
}

/// How many slices of `WAIT_SLICE_MS` make up `ms`: the most a
/// `sleep_until` counts before it gives up on the clock.
fn slices_in(ms: u64) -> u64 {
    ms.div_ceil(WAIT_SLICE_MS)
}

/// Sleep until the wall clock reaches `deadline_ms`, in slices of at most
/// `WAIT_SLICE_MS` (dec-1gx129, int-gmrvvh#ac2). Pure but for what it is
/// given: `now` reads the wall clock, `sleep` sleeps a number of
/// milliseconds, `stopped` says whether a stop was asked for.
///
/// It ends at whichever comes first:
/// - the wall clock at or past the deadline (`Satisfied`). After a wake
///   from sleep the clock has jumped past it during one slice, so the
///   next tick runs at once: on macOS a sleeping thread's slices do not
///   elapse while the Mac sleeps, and a sleep that only counted them
///   would cost a whole interval after every wake;
/// - `max_slices` slices counted (`TimedOut`), one interval's worth, so a
///   clock stepped back never makes it wait longer than one interval;
/// - a stop (`Stopped`), seen before each slice, so within one slice.
///
/// A deadline already behind the clock (a tick that took longer than the
/// interval) sleeps not at all.
fn sleep_until(
    deadline_ms: u64,
    now: &dyn Fn() -> u64,
    sleep: &mut dyn FnMut(u64),
    stopped: &dyn Fn() -> bool,
    max_slices: u64,
) -> WaitOutcome {
    let mut slices = 0;
    loop {
        if stopped() {
            return WaitOutcome::Stopped;
        }
        let now_ms = now();
        if now_ms >= deadline_ms {
            return WaitOutcome::Satisfied;
        }
        if slices >= max_slices {
            return WaitOutcome::TimedOut;
        }
        sleep((deadline_ms - now_ms).min(WAIT_SLICE_MS));
        slices += 1;
    }
}

/// How a `wait_until` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// `ready` held.
    Satisfied,
    /// The sleep budget ran out first.
    TimedOut,
    /// A stop was asked for.
    Stopped,
}

/// Look at `ready` every `step_ms` for up to `max_ms` of sleeping, leaving
/// within one slice of a stop. `ready` is looked at first, so a condition
/// that already holds wins over a stop. The bound counts sleeping, not
/// the time `ready` itself takes.
pub fn wait_until(ready: impl Fn() -> bool, max_ms: u64, step_ms: u64) -> WaitOutcome {
    wait_until_sleeping(ready, max_ms, step_ms, sleep_unstopped)
}

/// `wait_until` with the sleep given: it is asked for a number of
/// milliseconds and says whether a stop came meanwhile. A test passes its
/// own and counts what was asked for, which a clock on a loaded machine
/// cannot tell it.
fn wait_until_sleeping(
    ready: impl Fn() -> bool,
    max_ms: u64,
    step_ms: u64,
    mut sleep: impl FnMut(u64) -> bool,
) -> WaitOutcome {
    let step_ms = step_ms.max(1);
    let mut slept_ms = 0;
    loop {
        if ready() {
            return WaitOutcome::Satisfied;
        }
        if stopped() {
            return WaitOutcome::Stopped;
        }
        if slept_ms >= max_ms {
            return WaitOutcome::TimedOut;
        }
        let slice = step_ms.min(max_ms - slept_ms);
        if sleep(slice) {
            return WaitOutcome::Stopped;
        }
        slept_ms += slice;
    }
}

/// How long a tick that started a crawl waits for it to finish, so a
/// short delta crawl is spawned, ingested and folded by one tick.
pub const CRAWL_WAIT_MS: u64 = 10_000;

/// How often that wait looks.
const CRAWL_WAIT_STEP_MS: u64 = 250;

/// The shortest interval `--interval-secs` may name.
const MIN_INTERVAL_SECS: u64 = 1;

/// How long a failing crawl is left alone at most when `auto_refresh_hours`
/// is unset: the config file's own default.
const DEFAULT_BACKOFF_HOURS: u64 = 24;

/// When this daemon last ingested, so a short interval does not run a
/// merge-insert every second while a crawl stages batches. The lazy path
/// throttles its opportunistic ingest the same way, for the same reason:
/// the writer lock is shared with the MCP servers. Kept on the monotonic
/// clock: a wall clock that steps back must not hold the ingest.
static LAST_INGEST: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// How long `ingest_pending` is tried again while another writer holds the
/// table, so a tick beside a writing MCP server still gets its rows in.
const INGEST_RETRY_MS: u64 = 5_000;
const INGEST_RETRY_STEP_MS: u64 = 250;

fn since_last_ingest_ms() -> u64 {
    LAST_INGEST
        .lock()
        .unwrap()
        .map(|at| at.elapsed().as_millis() as u64)
        .unwrap_or(u64::MAX)
}

fn remember_ingest() {
    *LAST_INGEST.lock().unwrap() = Some(std::time::Instant::now());
}

/// `ingest_pending`, tried again while another writer holds the table,
/// for up to `INGEST_RETRY_MS`.
fn ingest_before_giving_up() -> Result<Value, String> {
    let mut waited_ms = 0;
    loop {
        match crate::index::ingest_pending() {
            Ok(report) if report.get("skipped").is_none() => return Ok(report),
            Ok(report) if waited_ms < INGEST_RETRY_MS && !stopped() => {
                if sleep_unstopped(INGEST_RETRY_STEP_MS) {
                    return Err(format!(
                        "stopped while waiting to ingest: {}",
                        report["skipped"]
                    ));
                }
                waited_ms += INGEST_RETRY_STEP_MS;
            }
            Ok(report) => {
                return Err(format!(
                    "could not ingest, the index is busy with another writer: {}",
                    report["skipped"]
                ))
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// When a crawl was last started, as far as this process knows: its own
/// last start, or the one the heartbeat on disk remembered. Taken before
/// the spawn, whatever comes of it: a worker that starts and dies before
/// writing any state leaves no other trace of the attempt.
static LAST_SPAWN_MS: AtomicU64 = AtomicU64::new(0);

/// Crawls this process started that ended without writing a terminal
/// state (a worker that cannot write the state at all). Counted as
/// failures, or such a worker would be started at every interval for as
/// long as the disk stays full.
static SILENT_FAILURES: AtomicU64 = AtomicU64::new(0);

/// The start stamp already counted as silent, so one attempt counts once.
static SILENT_COUNTED_FOR: Mutex<Option<u64>> = Mutex::new(None);

/// Held for as long as this process is the data dir's one daemon.
static DAEMON_LOCK: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// `bite daemon run`: tick until asked to stop. Returns the exit code and
/// the JSON to print, which is the last tick's heartbeat, why the daemon
/// never started, or that it stopped. `once` runs a single tick. A tick
/// that could not do what it decided exits 1 under `--once`. A stop
/// exits 0, or 3 under `--once` when it came before the tick could finish.
/// A daemon whose bite was replaced on disk exits 0 at its next tick, so
/// launchd starts the new one (`--once` exits 3: its tick never ran).
pub fn run(once: bool, interval_secs: u64) -> Result<(i32, Value), BiteError> {
    let interval_ms = interval_secs.max(MIN_INTERVAL_SECS).saturating_mul(1000);
    // First of all, so a stop that arrives while the daemon is still
    // starting is a clean one.
    install_signal_handlers()
        .map_err(|e| cli_error(format!("cannot install the signal handlers: {e}")))?;
    match take_daemon_lock()? {
        DaemonLock::Held => {}
        DaemonLock::HeldElsewhere(holder) => {
            return Ok((1, json!({ "running_elsewhere": true, "pid": holder })));
        }
    }
    // What this daemon started from, so it can tell when the bite on disk
    // is no longer that file (see `step_aside`).
    let started_from = started_from(
        std::env::current_exe().ok(),
        std::env::args_os().next(),
        &file_identity,
    );
    // Who started it, read now that it is starting (see
    // `started_by_launchd`), for every heartbeat it writes.
    BY_LAUNCHD.store(started_by_launchd(), Ordering::SeqCst);
    // A daemon that restarted, or a `--once` with no memory of its own,
    // keeps what the daemon before it knew: when it last started a crawl,
    // and how many starts ended silently.
    let now = crate::index::now_ms();
    if let Some(previous) = read_heartbeat(&heartbeat_path()) {
        let started = trusted_crawl_started(&previous, now);
        remember_start(started);
        SILENT_FAILURES.store(previous.silent_failures, Ordering::SeqCst);
        // A count inherited came with a start already counted. Without
        // this every restart, and every `--once` under a supervisor,
        // would count that start once more and climb the backoff with no
        // new failure. (If the daemon died while a newer crawl was still
        // running, that one is taken as counted too: an under-count,
        // which is the safe way round.)
        if previous.silent_failures > 0 {
            *SILENT_COUNTED_FOR.lock().unwrap() = started;
        }
        // Failed installs of the crawl worker stay on the ladder across a
        // restart, or a missing toolchain would be tried at every start.
        InstallBook {
            failures: previous.install_failures,
            last_ms: previous.install_last_ms,
        }
        .store();
        // An unreadable crawl state is counted from its first sighting
        // across restarts, or a daemon relaunched often would never move it.
        UNREADABLE_SINCE_MS.store(previous.unreadable_since_ms.unwrap_or(0), Ordering::SeqCst);
    }

    // How many daemons in a row stepped aside before any of them ticked,
    // as the heartbeat before this one says. Three, and this one stays up
    // (see `MAX_STEP_ASIDES`).
    let mut step_asides = previous_step_asides();
    let mut said_staying = false;
    let mut unclean = false;
    loop {
        if stopped() {
            break;
        }
        if step_asides >= MAX_STEP_ASIDES {
            if !said_staying {
                eprintln!(
                    "bite daemon: {MAX_STEP_ASIDES} indexers in a row stepped aside before any tick; staying up and ticking regardless"
                );
                said_staying = true;
            }
        } else if let Some(path) = replaced(&started_from, &file_identity) {
            let stepped_aside = step_aside(&path, step_asides + 1);
            return Ok((
                stepped_aside_exit(once),
                json!({ "stopped": true, "stepped_aside": stepped_aside }),
            ));
        }
        let started_ms = crate::index::now_ms();
        let Tick::Done(done) = tick() else {
            break;
        };
        let written = write_heartbeat(&done.beat);
        if let Err(e) = &written {
            // Said where a person looks, and then the daemon keeps going:
            // ending here (a full disk does it) would take down the one
            // thing that catches up when the disk is freed.
            eprintln!("bite daemon: cannot write the heartbeat: {e}");
        }
        // A tick ran: whatever was inherited is history.
        step_asides = 0;
        unclean |= !done.clean || written.is_err();
        if once {
            return match written {
                Err(e) => Err(cli_error(format!("cannot write the heartbeat: {e}"))),
                Ok(()) if done.stopped_early => {
                    Ok((3, serde_json::to_value(&done.beat).unwrap_or(Value::Null)))
                }
                Ok(()) => Ok((
                    i32::from(unclean),
                    serde_json::to_value(&done.beat).unwrap_or(Value::Null),
                )),
            };
        }
        // Ticks keep to the wall clock (dec-1gx129): the next one is due
        // one interval after this one started, so a long tick does not
        // drift, a wake from sleep ticks at once, and a clock stepped back
        // waits at most one interval of slices.
        let next_tick = sleep_until(
            started_ms.saturating_add(interval_ms),
            &crate::index::now_ms,
            &mut |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
            &stopped,
            slices_in(interval_ms),
        );
        if next_tick == WaitOutcome::Stopped {
            break;
        }
    }
    // Stopped. A daemon asked to stop exits 0 whatever its ticks ran into
    // (they are on disk, in the heartbeat); a `--once` stopped before its
    // tick could finish did not do what it was asked, and says so.
    Ok((if once { 3 } else { 0 }, json!({ "stopped": true })))
}

/// How a tick ended.
enum Tick {
    /// It ran and has a heartbeat.
    Done(TickDone),
    /// A stop was asked for before it had anything to say. Nothing is
    /// written: the previous heartbeat stands, whole.
    Stopped,
}

struct TickDone {
    beat: Heartbeat,
    /// False when the tick could not do what it decided.
    clean: bool,
    /// A stop cut the tick short after it had started a crawl: what it
    /// did is on disk, what it did not get to is not.
    stopped_early: bool,
}

/// What the crawl state file said, read the way a tick needs it, and the
/// way `bite index status` reads it too (`seen_from_state`).
pub(crate) struct Seen {
    /// The state's name; `never_run` when there is no file, `unknown` when
    /// there is one that cannot be read or names no state.
    pub(crate) state: String,
    pub(crate) bulk: bool,
    pub(crate) terminal: bool,
    pub(crate) last_completed_ms: Option<u64>,
    /// `backfill_edge_ms`: the oldest window edge the Mail backfill has
    /// covered (dec-0s3jhm), when the state has one.
    pub(crate) backfill_edge_ms: Option<u64>,
    /// The Mail backfill has reached the 365-day horizon, as
    /// `backfill_complete_of` reads it.
    pub(crate) backfill_complete: bool,
    /// `backfill_gaps`: the backfill windows the retry cap crossed with a
    /// mailbox that could not be read (dec-pr2064), as `(from_ms, to_ms)`,
    /// newest last. Only well-formed spans, at most `MAX_BACKFILL_GAPS`;
    /// none when the key is absent (dec-aqxk9y).
    pub(crate) backfill_gaps: Vec<(u64, u64)>,
    /// The retry cap's count while one runs: `(backfill_skip_count,
    /// backfill_skip_edge_ms)`, how many crawls in a row ended the window
    /// at that edge with a mailbox skipped. None when either key is absent
    /// or not what the worker writes (dec-aqxk9y).
    pub(crate) backfill_skip: Option<(u64, u64)>,
    pub(crate) updated_at_ms: Option<u64>,
    pub(crate) failures: u64,
    /// A `blocked` state's `reason`, when it is a token (`[a-z_]{1,32}`);
    /// None for any other state.
    pub(crate) reason: Option<String>,
    /// A `blocked` state's `probe`, when it is a token
    /// (`[a-z_]{1,32}:(-?[0-9]{1,6}|none)`); None for any other state.
    pub(crate) probe: Option<String>,
}

impl Seen {
    fn unknown() -> Self {
        Seen {
            state: "unknown".to_string(),
            bulk: false,
            terminal: false,
            last_completed_ms: None,
            backfill_edge_ms: None,
            backfill_complete: false,
            backfill_gaps: Vec::new(),
            backfill_skip: None,
            updated_at_ms: None,
            failures: 0,
            reason: None,
            probe: None,
        }
    }
}

/// The most gaps the worker keeps in `backfill_gaps` (more than the 37
/// backfill windows of the longest plan, so none of one pass is dropped),
/// and the most the status reads: `BackfillSkips.maxGaps` in
/// MailCrawler.swift, kept equal by a fence test.
pub(crate) const MAX_BACKFILL_GAPS: usize = 40;

/// How many crawls in a row may end the backfill window at the edge with a
/// mailbox skipped before the worker crosses it (`BackfillProgress.skipCap`
/// in MailCrawler.swift, dec-pr2064, kept equal by a fence test).
pub(crate) const BACKFILL_SKIP_CAP: u64 = 3;

/// `backfill_gaps` as the status reads it: every element that is an object
/// whose `from_ms` and `to_ms` are non-negative integers with from <= to,
/// the newest `MAX_BACKFILL_GAPS` of them; an absent key, or one that is
/// not an array, is no gap (dec-aqxk9y). Pure.
fn backfill_gaps_of(state: &Value) -> Vec<(u64, u64)> {
    let gaps: Vec<(u64, u64)> = state
        .get("backfill_gaps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|gap| {
            let from = gap.get("from_ms")?.as_u64()?;
            let to = gap.get("to_ms")?.as_u64()?;
            (from <= to).then_some((from, to))
        })
        .collect();
    let skip = gaps.len().saturating_sub(MAX_BACKFILL_GAPS);
    gaps[skip..].to_vec()
}

/// The retry cap's running count: `backfill_skip_count` above 0 with a
/// non-negative integer `backfill_skip_edge_ms` beside it, as the worker
/// writes the two together; anything else is no count (dec-aqxk9y). Pure.
fn backfill_skip_of(state: &Value) -> Option<(u64, u64)> {
    let count = state
        .get("backfill_skip_count")?
        .as_u64()
        .filter(|n| *n > 0)?;
    let edge = state.get("backfill_skip_edge_ms")?.as_u64()?;
    Some((count, edge))
}

/// Whether the Mail backfill still has windows to walk (dec-0s3jhm): the
/// crawl state does not read as complete (`backfill_complete_of`). One rule
/// for the tick's gate and the status's coverage. Pure.
pub(crate) fn backfill_pending(seen: &Seen) -> bool {
    !seen.backfill_complete
}

/// Whether a crawl state's backfill is complete. With no watermark it is
/// not: a first crawl (or one after a wipe or a rebuilt store) starts the
/// backfill over, whatever the file says. With one, it is when the state
/// says `backfill_complete: true`; when it has no `backfill_edge_ms` key at
/// all, since that state was left by a worker older than the cursor, whose
/// watermark only a whole 35-window plan could stamp (asm-703mbm); and when
/// the edge is already at or past the horizon as the watermark's crawl drew
/// it, so a plan has no backfill window left to walk. Otherwise (an edge
/// above the horizon, and the flag not true) it is pending. Pure.
fn backfill_complete_of(state: &Value, watermark_ms: Option<u64>) -> bool {
    let Some(watermark_ms) = watermark_ms else {
        return false;
    };
    if state.get("backfill_complete").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match state.get("backfill_edge_ms") {
        None => true,
        Some(edge) => edge
            .as_u64()
            .is_some_and(|edge| edge <= watermark_ms.saturating_sub(crate::index::MAIL_HORIZON_MS)),
    }
}

/// A `probe` the status and the daemon may read:
/// `[a-z_]{1,32}:(-?[0-9]{1,6}|none)`, the shape the worker writes.
pub(crate) fn is_probe_token(probe: &str) -> bool {
    let Some((name, code)) = probe.split_once(':') else {
        return false;
    };
    let digits = code.strip_prefix('-').unwrap_or(code);
    crate::index::is_reason_token(name)
        && (code == "none"
            || ((1..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())))
}

/// The `reason` and `probe` of a `blocked` crawl state, each only when it
/// is a token (dec-39q2g1); both None for any other state.
fn block_tokens(state: &Value) -> (Option<String>, Option<String>) {
    if state.get("state").and_then(Value::as_str) != Some("blocked") {
        return (None, None);
    }
    let token = |key: &str, ok: fn(&str) -> bool| {
        state
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| ok(text))
            .map(str::to_string)
    };
    (
        token("reason", crate::index::is_reason_token),
        token("probe", is_probe_token),
    )
}

/// Read `crawl-state.json` in `data`. No file is `never_run`; a file that
/// cannot be read or parsed, or with no string `state`, is `unknown`,
/// which is not the same thing: only the first may start a crawl.
pub(crate) fn read_crawl_state_from(data: &std::path::Path) -> Seen {
    read_crawl_state_file(data).0
}

/// What reading the crawl state found, beyond `Seen`: whether a file that
/// reads `unknown` is bad in itself, which moving it aside fixes, or could
/// not be read this time, which it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrawlStateRead {
    /// No file: `never_run`.
    Missing,
    /// A state with a string `state`.
    Readable,
    /// The content is bad: not JSON, no string `state`, not a plain file
    /// (a link, a directory) or over 1 MiB. Moved aside after an interval.
    BadContent,
    /// A plain file the system would not read this time (a permission, an
    /// I/O error, too many open files, a timeout): `unknown` for the tick,
    /// and never moved, since the file itself may be whole.
    ReadFailed,
}

/// `read_crawl_state_from` with what the read found.
pub(crate) fn read_crawl_state_file(data: &std::path::Path) -> (Seen, CrawlStateRead) {
    let path = data.join("crawl-state.json");
    let read = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (seen_from_state(None), CrawlStateRead::Missing)
        }
        Err(_) => return (Seen::unknown(), CrawlStateRead::ReadFailed),
        Ok(meta) if !meta.is_file() || meta.len() > STATE_FILE_MAX_BYTES => {
            return (Seen::unknown(), CrawlStateRead::BadContent)
        }
        Ok(_) => std::fs::read(&path),
    };
    crawl_state_of_read(read)
}

/// What the bytes of a plain crawl-state file, or the error reading them,
/// say. Pure.
pub(crate) fn crawl_state_of_read(read: std::io::Result<Vec<u8>>) -> (Seen, CrawlStateRead) {
    let text = match read {
        Ok(text) => text,
        // Gone between the look and the read: a worker's rename, or a person.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (seen_from_state(None), CrawlStateRead::Missing)
        }
        Err(_) => return (Seen::unknown(), CrawlStateRead::ReadFailed),
    };
    if text.len() as u64 > STATE_FILE_MAX_BYTES {
        return (Seen::unknown(), CrawlStateRead::BadContent);
    }
    let Ok(state) = serde_json::from_slice::<Value>(&text) else {
        return (Seen::unknown(), CrawlStateRead::BadContent);
    };
    let seen = seen_from_state(Some(&state));
    let read = if seen.state == "unknown" {
        CrawlStateRead::BadContent
    } else {
        CrawlStateRead::Readable
    };
    (seen, read)
}

// ── a crawl state that cannot be read (dec-bj7vt1, int-gmrvvh#ac5) ──

/// What a tick does about a crawl state it cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadableAction {
    /// Leave it: it may be a worker's write under way, or a person's.
    Wait,
    /// Rename it aside: it has been unreadable for a whole interval, and
    /// nothing has written it for as long.
    MoveAside,
}

/// Whether to move an unreadable crawl state aside: once one crawl interval
/// has passed since this daemon (or the one before it) first saw it
/// unreadable, and since the file was last written. The worker writes
/// through an atomic rename, so a file a worker is writing is never
/// unreadable for long; the mtime makes sure of it. An mtime further ahead
/// than one interval was written by a wrong clock and says nothing (the
/// first sighting alone decides), as for every other stamp (dec-cr94ew); a
/// nearer one holds until it is an interval old. No mtime (it could not be
/// read) leaves the first sighting alone too. A first sighting ahead of the
/// clock has not elapsed. Pure.
pub fn unreadable_action(
    first_seen_ms: u64,
    mtime_ms: Option<u64>,
    now_ms: u64,
) -> UnreadableAction {
    let mtime_ms = mtime_ms.filter(|at| *at <= now_ms.saturating_add(CRAWL_DUE_MS));
    if elapsed(now_ms, Some(first_seen_ms), CRAWL_DUE_MS) && elapsed(now_ms, mtime_ms, CRAWL_DUE_MS)
    {
        UnreadableAction::MoveAside
    } else {
        UnreadableAction::Wait
    }
}

/// When this daemon first saw the crawl state unreadable, while it still
/// is; 0 when it reads (or is not there).
static UNREADABLE_SINCE_MS: AtomicU64 = AtomicU64::new(0);

/// `UNREADABLE_SINCE_MS` for the heartbeat.
fn unreadable_since_ms() -> Option<u64> {
    match UNREADABLE_SINCE_MS.load(Ordering::SeqCst) {
        0 => None,
        at => Some(at),
    }
}

/// How many crawl states moved aside are kept: the newest three.
const UNREADABLE_KEPT: usize = 3;

/// What a crawl state moved aside is renamed to, followed by the epoch ms.
const UNREADABLE_PREFIX: &str = "crawl-state.json.unreadable-";

/// Keep the newest `UNREADABLE_KEPT` crawl states moved aside in `data` and
/// delete the older ones: only files of that name, never anything else.
fn prune_unreadable(data: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(data) else {
        return;
    };
    let mut moved: Vec<(u64, std::path::PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let ms = name.strip_prefix(UNREADABLE_PREFIX)?;
            if ms.is_empty() || !ms.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((ms.parse().ok()?, entry.path()))
        })
        .collect();
    moved.sort_by(|a, b| b.cmp(a));
    for (_, path) in moved.into_iter().skip(UNREADABLE_KEPT) {
        // A link or a directory moved aside goes as itself, never through.
        let gone = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&path),
            Ok(_) => std::fs::remove_file(&path),
            Err(e) => Err(e),
        };
        if let Err(e) = gone {
            eprintln!("bite daemon: cannot remove an old unreadable crawl state: {e}");
        }
    }
}

/// The crawl state in `data` as `read` found it, looked after: a readable
/// one (or none) ends any count of it being unreadable, and so does one the
/// system would not read this time (a permission, an I/O error): its
/// content may be whole, so it is never moved for that. One whose content
/// is bad is counted from the first time it was seen so, and moved aside
/// to `crawl-state.json.unreadable-<ms>` once `unreadable_action` says so
/// (a link, a directory or an oversize file the same way, renamed as
/// itself). True when it was moved this tick: the next tick reads
/// `never_run`.
fn look_after_unreadable(data: &std::path::Path, read: CrawlStateRead, now_ms: u64) -> bool {
    if read != CrawlStateRead::BadContent {
        UNREADABLE_SINCE_MS.store(0, Ordering::SeqCst);
        return false;
    }
    // First seen now, or as the daemon before this one saw it; a sighting
    // ahead of the clock (it stepped back) counts from now.
    let first_seen = unreadable_since_ms().map_or(now_ms, |at| at.min(now_ms));
    UNREADABLE_SINCE_MS.store(first_seen, Ordering::SeqCst);
    let path = data.join("crawl-state.json");
    let mtime_ms = std::fs::symlink_metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_millis() as u64);
    if unreadable_action(first_seen, mtime_ms, now_ms) == UnreadableAction::Wait {
        return false;
    }
    let mut at_ms = now_ms;
    let aside = loop {
        let aside = data.join(format!("{UNREADABLE_PREFIX}{at_ms}"));
        if std::fs::symlink_metadata(&aside).is_err() {
            break aside;
        }
        at_ms += 1;
    };
    match std::fs::rename(&path, &aside) {
        Ok(()) => {
            UNREADABLE_SINCE_MS.store(0, Ordering::SeqCst);
            prune_unreadable(data);
            true
        }
        Err(e) => {
            // A folder that is not writable: the status's hint names the
            // step for a person, and the next tick tries again.
            eprintln!("bite daemon: cannot move the unreadable crawl state aside: {e}");
            false
        }
    }
}

/// `Seen` for a crawl state that was read elsewhere: `None` when there is
/// no file, a value that names no state for `unknown`. What
/// `bite index status` reads the file through, so a status and a tick
/// never disagree about what is in it.
pub(crate) fn seen_from_state(state: Option<&Value>) -> Seen {
    let Some(state) = state else {
        return Seen {
            state: "never_run".to_string(),
            ..Seen::unknown()
        };
    };
    let state_name = match state.get("state").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => name,
        _ => return Seen::unknown(),
    };
    let (reason, probe) = block_tokens(state);
    let last_completed_ms = state.get("mail_completed_at").and_then(Value::as_u64);
    Seen {
        // A worker that wrote `blocked` has ended, as it does after any
        // other terminal write, so its start is no silent failure; nor is
        // it a failure at all (dec-39q2g1): `account_last_start` gives it an
        // arm of its own.
        terminal: matches!(state_name, "done" | "failed" | "cancelled" | "blocked"),
        reason,
        probe,
        state: state_name.to_string(),
        bulk: state
            .get("job_id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.starts_with("bulk-")),
        last_completed_ms,
        backfill_edge_ms: state.get("backfill_edge_ms").and_then(Value::as_u64),
        backfill_complete: backfill_complete_of(state, last_completed_ms),
        backfill_gaps: backfill_gaps_of(state),
        backfill_skip: backfill_skip_of(state),
        updated_at_ms: state
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.timestamp_millis().max(0) as u64),
        failures: state.get("failures").and_then(Value::as_u64).unwrap_or(0),
    }
}

/// `auto_refresh_hours` in ms: the lazy path's backoff, so one setting
/// governs both. Here it is the cap the failure backoff grows up to. Read
/// by the status too, which reports a daemon's next crawl from the same
/// gates a tick uses.
pub(crate) fn backoff_cap_ms() -> u64 {
    bite_core::config::Config::cached()
        .auto_refresh_hours
        .unwrap_or(DEFAULT_BACKOFF_HOURS)
        .saturating_mul(3_600_000)
}

fn last_spawn_ms() -> Option<u64> {
    match LAST_SPAWN_MS.load(Ordering::SeqCst) {
        0 => None,
        at => Some(at),
    }
}

/// Forget every start and silent failure this daemon knows.
fn forget_starts() {
    LAST_SPAWN_MS.store(0, Ordering::SeqCst);
    SILENT_FAILURES.store(0, Ordering::SeqCst);
    *SILENT_COUNTED_FOR.lock().unwrap() = None;
}

/// Put this process's own start stamp on the clock as it is now
/// (`own_start_on_clock`), before a tick reads it for anything: the
/// decision, the silent-failure accounting and the heartbeat all see the
/// same stamp. Stored back, so a stamp from before a step back no longer
/// outweighs the next start in `remember_start`'s `fetch_max`, and the
/// start already counted as silent stays counted under its new stamp.
fn settle_own_start(now_ms: u64) {
    let stored = last_spawn_ms();
    let settled = own_start_on_clock(stored, now_ms);
    if settled == stored {
        return;
    }
    LAST_SPAWN_MS.store(settled.unwrap_or(0), Ordering::SeqCst);
    let mut counted = SILENT_COUNTED_FOR.lock().unwrap();
    if *counted == stored {
        *counted = settled;
    }
}

/// A start remembered by this process or inherited from the heartbeat
/// here on too, when it is later than what this process remembers.
fn remember_start(started_ms: Option<u64>) {
    if let Some(at) = started_ms {
        LAST_SPAWN_MS.fetch_max(at, Ordering::SeqCst);
    }
}

/// What a tick concludes about the last crawl a daemon started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastStart {
    /// No start to account for.
    None,
    /// The crawl is still going: nothing to conclude.
    Running,
    /// It ended, and wrote that it ended well: any silent streak is over.
    EndedWell,
    /// It ended, and wrote that it ended badly: its own counter has it.
    EndedBadly,
    /// It ended by writing `blocked`: it found no access and stopped. That
    /// is no failure (the worker leaves `failures` as it was) and no silent
    /// one (it wrote its ending): a re-probe neither adds to the silent
    /// streak nor ends it, so it never pushes the next real failure toward
    /// the backoff.
    Blocked,
    /// It left no terminal state behind, and was already counted.
    SilentCounted,
    /// It left no terminal state behind: to be counted.
    Silent,
}

/// The verdict on the crawl started at `start_ms`, from what the tick
/// read. The worker stamps the crawl state in whole seconds, so the
/// comparison is made at that granularity: a terminal write landing in
/// the same second as the start counts as having been written (an
/// earlier crawl's terminal state read as this one's undercounts a
/// silent failure, which is the safe way to be wrong).
fn account_last_start(
    seen: &Seen,
    crawler_alive: bool,
    start_ms: Option<u64>,
    counted: bool,
) -> LastStart {
    let Some(start) = start_ms else {
        return LastStart::None;
    };
    let second = start - start % 1000;
    if seen.terminal && seen.updated_at_ms.is_some_and(|at| at >= second) {
        return match seen.state.as_str() {
            "done" => LastStart::EndedWell,
            "blocked" => LastStart::Blocked,
            _ => LastStart::EndedBadly,
        };
    }
    if crawler_alive {
        return LastStart::Running;
    }
    if counted {
        LastStart::SilentCounted
    } else {
        LastStart::Silent
    }
}

/// Has the crawl this daemon started at `pid` exited? Asked of the
/// kernel, about this daemon's own child: exact, and it collects the
/// exit at once. The pidfile's probe cannot answer this so early: until
/// a new crawl's exec completes it still shows the spawner's name, and
/// the probe would take it for something else.
fn crawl_has_exited(pid: u32) -> bool {
    let pid_i32 = i32::try_from(pid).ok().filter(|pid| *pid > 0);
    let Some(pid_i32) = pid_i32 else {
        return true;
    };
    // SAFETY: `waitpid` on this daemon's own child, with `WNOHANG`,
    // collects its exit if it has one and blocks for no one.
    let waited = unsafe { libc::waitpid(pid_i32, std::ptr::null_mut(), libc::WNOHANG) };
    waited == pid_i32 || (waited < 0 && !crate::index::pid_alive(pid_i32))
}

/// Collect the exits of crawls this daemon started. Their handles are
/// not kept (a crawl is detached by design), so without this a finished
/// one lingers as a zombie for the daemon's lifetime, holding its pid.
fn reap_finished_crawls() {
    // SAFETY: `waitpid` on any child, with `WNOHANG`, only collects exits
    // that already happened and blocks for no one; -1 ends the loop.
    unsafe { while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {} }
}

/// Crawls that ended without a terminal state. The file's counter never
/// hears of them, so they are counted here, each start once, and the
/// count ends with the next crawl that ends well.
fn silent_failures(seen: &Seen, crawler_alive: bool) -> u64 {
    // No crawl state at all and no heartbeat: `index wipe` took both, and
    // with them everything there was to account for. (A worker that died
    // before writing state leaves the heartbeat the tick before it
    // wrote, so there the start is kept and spaced.)
    if seen.state == "never_run" && last_spawn_ms().is_some() && !heartbeat_path().exists() {
        forget_starts();
    }
    let start = last_spawn_ms();
    let counted = *SILENT_COUNTED_FOR.lock().unwrap() == start && start.is_some();
    let last = account_last_start(seen, crawler_alive, start, counted);
    match last {
        LastStart::EndedWell => *SILENT_COUNTED_FOR.lock().unwrap() = None,
        LastStart::Silent => *SILENT_COUNTED_FOR.lock().unwrap() = start,
        _ => {}
    }
    let count = silent_after(last, SILENT_FAILURES.load(Ordering::SeqCst));
    SILENT_FAILURES.store(count, Ordering::SeqCst);
    count
}

/// The silent streak after a tick's verdict on the last start. Pure. Only
/// a start that left nothing behind adds one, only a crawl that ended well
/// ends it; a block, a failure the crawl state counts, a crawl still going
/// and a start already counted leave it as it was.
fn silent_after(last: LastStart, silent: u64) -> u64 {
    match last {
        LastStart::EndedWell => 0,
        LastStart::Silent => silent.saturating_add(1),
        LastStart::None
        | LastStart::Running
        | LastStart::EndedBadly
        | LastStart::Blocked
        | LastStart::SilentCounted => silent,
    }
}

// ── installing the crawl worker (dec-2bv5fr, int-gmrvvh#ac3) ──

/// Installs of the crawl worker in a row that failed, as this daemon knows
/// them: its own, or what the heartbeat before it said.
static INSTALL_FAILURES: AtomicU64 = AtomicU64::new(0);

/// When the last of those failures was seen; 0 when none is recorded.
static INSTALL_LAST_MS: AtomicU64 = AtomicU64::new(0);

/// How the installs of the crawl worker stand: the failures in a row, and
/// when the last was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallBook {
    pub failures: u64,
    pub last_ms: Option<u64>,
}

impl InstallBook {
    fn load() -> Self {
        InstallBook {
            failures: INSTALL_FAILURES.load(Ordering::SeqCst),
            last_ms: match INSTALL_LAST_MS.load(Ordering::SeqCst) {
                0 => None,
                at => Some(at),
            },
        }
    }

    fn store(self) {
        INSTALL_FAILURES.store(self.failures, Ordering::SeqCst);
        INSTALL_LAST_MS.store(self.last_ms.unwrap_or(0), Ordering::SeqCst);
    }
}

/// How long the next install waits after `failures` failed installs in a
/// row: the failure ladder's own steps from its first rung, 15 minutes,
/// then 30, 60 and on, doubling up to `cap_ms`. A missing Swift toolchain
/// is not tried again every minute.
pub fn install_hold_ms(failures: u64, cap_ms: u64) -> u64 {
    backoff_ms(
        failures.saturating_add(MAX_EAGER_FAILURES.saturating_sub(1)),
        cap_ms,
    )
}

/// Does a tick start an install of the crawl worker? Never while it is the
/// one this bite builds or an install is alive; at once when no install
/// failed; after the ladder's hold from the last failure otherwise. A
/// failure stamped further ahead than the cap was written by a wrong clock
/// and holds nothing; a nearer one keeps holding. Pure.
pub fn install_due(
    state: crate::helper::WorkerState,
    alive: bool,
    failures: u64,
    last_ms: Option<u64>,
    now_ms: u64,
    cap_ms: u64,
) -> bool {
    if state == crate::helper::WorkerState::Ready || alive {
        return false;
    }
    if failures == 0 {
        return true;
    }
    let last = last_ms.filter(|at| *at <= now_ms.saturating_add(cap_ms));
    elapsed(now_ms, last, install_hold_ms(failures, cap_ms))
}

/// What a tick does about the crawl worker, from what it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallStep {
    /// The book after this tick.
    pub book: InstallBook,
    /// Start an install now.
    pub start: bool,
    /// `detail.install`: `installing` while one is alive or starts now,
    /// `failed` while the worker is not the one this bite builds and the
    /// last install failed, absent otherwise.
    pub word: Option<&'static str>,
}

/// The install rule of one tick. `state` is the worker's; `alive`, an
/// install is running; `ended`, an install was started and is no longer
/// running (its pidfile is there and its process is not); `crawl_due`, the
/// tick would start a crawl. An install that ended without a worker this
/// bite builds is one failure more, stamped now; a worker that is ready
/// resets the book. Pure.
pub fn install_step(
    state: crate::helper::WorkerState,
    alive: bool,
    ended: bool,
    crawl_due: bool,
    book: InstallBook,
    now_ms: u64,
    cap_ms: u64,
) -> InstallStep {
    if state == crate::helper::WorkerState::Ready {
        return InstallStep {
            book: InstallBook {
                failures: 0,
                last_ms: None,
            },
            start: false,
            word: None,
        };
    }
    if alive {
        return InstallStep {
            book,
            start: false,
            word: Some("installing"),
        };
    }
    let book = if ended {
        InstallBook {
            failures: book.failures.saturating_add(1),
            last_ms: Some(now_ms),
        }
    } else {
        book
    };
    let start = crawl_due && install_due(state, false, book.failures, book.last_ms, now_ms, cap_ms);
    let word = if start {
        Some("installing")
    } else if book.failures > 0 {
        Some("failed")
    } else {
        None
    };
    InstallStep { book, start, word }
}

/// The pid of the install a daemon started, in the data dir.
fn install_pid_path(data: &std::path::Path) -> std::path::PathBuf {
    data.join("install.pid")
}

/// Where an install's output goes, private, in the data dir.
fn install_log_path(data: &std::path::Path) -> std::path::PathBuf {
    data.join("install-helper.log")
}

/// Is this `ps -o stat= -o comm=` line and `ps -o args=` line a live
/// `bite install-helper`? A zombie has exited and only waits to be reaped.
pub fn is_install_process(stat_comm_line: &str, args_line: &str) -> bool {
    let mut columns = stat_comm_line.trim().splitn(2, char::is_whitespace);
    let state = columns.next().unwrap_or("");
    let comm = columns.next().unwrap_or("");
    !state.is_empty()
        && !state.starts_with('Z')
        && executable_is_bite(comm)
        && args_line
            .split_whitespace()
            .any(|arg| arg == "install-helper")
}

/// The install a daemon started, as its pidfile says: whether there is one
/// recorded (`pending`), and whether it is alive. Alive is a live
/// `bite install-helper` at that pid, or a pid that is up behind a pidfile
/// written moments ago (until its exec completes it shows the spawner's
/// arguments). When no `ps` could run, a pid that is up is alive: the safe
/// way round, since an install beside an install is the worse mistake.
fn install_child(data: &std::path::Path) -> (bool, bool) {
    let path = install_pid_path(data);
    let Ok(text) = read_state_file(&path) else {
        return (false, false);
    };
    let pid = String::from_utf8_lossy(&text)
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|pid| *pid > 0);
    let Some(pid) = pid else {
        // A pidfile that names no process: an install nobody can see.
        return (true, false);
    };
    if !crate::index::pid_alive(pid) {
        return (true, false);
    }
    let written_ms = std::fs::symlink_metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_millis() as u64);
    if crate::index::pidfile_is_starting(
        written_ms,
        crate::index::now_ms(),
        crate::index::CRAWL_STARTING_MS,
    ) {
        return (true, true);
    }
    let read = |ps: &str, columns: &[&str]| {
        let mut cmd = std::process::Command::new(ps);
        for column in columns {
            cmd.args(["-o", column]);
        }
        cmd.args(["-p", &pid.to_string()])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    for ps in PS_CANDIDATES {
        let (Some(stat_comm), Some(args)) = (read(ps, &["stat=", "comm="]), read(ps, &["args="]))
        else {
            continue;
        };
        return (true, is_install_process(&stat_comm, &args));
    }
    (true, true)
}

/// Start `bite install-helper --force` as a child of this daemon: the
/// current executable, fixed arguments, nothing on stdin, its output into
/// the private `install-helper.log`, in a process group of its own like a
/// crawl, so it outlives the daemon. Never waited for: a Swift build takes
/// minutes. Its pid goes into `install.pid`.
fn start_install(data: &std::path::Path) -> Result<u32, String> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;

    let exe = std::env::current_exe().map_err(|e| format!("cannot name this bite: {e}"))?;
    let log_path = install_log_path(data);
    let log = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&log_path)
        .map_err(|e| format!("cannot open the install log: {e}"))?;
    let _ = bite_core::fsops::tighten_file(&log_path);
    let err = log
        .try_clone()
        .map_err(|e| format!("cannot open the install log: {e}"))?;
    let child = std::process::Command::new(exe)
        .args(["install-helper", "--force"])
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot start the crawl worker's install: {e}"))?;
    let pid = child.id();
    // The handle is not kept: `reap_finished_crawls` collects its exit.
    drop(child);
    if let Err(e) =
        bite_core::fsops::write_private(&install_pid_path(data), pid.to_string().as_bytes())
    {
        // An install nobody can see would be started again beside itself.
        // SAFETY: a plain SIGTERM to the child this daemon just started.
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        return Err(format!("cannot record the install: {e}"));
    }
    Ok(pid)
}

/// One tick: read, decide, start a crawl when one is due, ingest what is
/// staged, and say what happened.
fn tick() -> Tick {
    reap_finished_crawls();
    let now = crate::index::now_ms();
    settle_own_start(now);
    let data = bite_core::config::data_dir();
    let mut detail = serde_json::Map::new();
    let mut error: Option<String> = None;
    // The store first (dec-sp347e, int-gmrvvh#ac4): one whose own files
    // cannot be read is moved aside and an empty one opened, before
    // anything ingests into it. Once open it stays open for the daemon's
    // life, so this costs nothing after the first tick.
    match crate::index::daemon_store_check(now) {
        Ok(crate::index::StoreCheck::Rebuilt { .. }) => {
            detail.insert("rebuilt".into(), json!(true));
        }
        // A writer in another process holds the broken store's lock: the
        // store moves on a later tick, once it has let go.
        Ok(crate::index::StoreCheck::Busy) => {
            detail.insert("store_busy".into(), json!(true));
        }
        // Rebuilt less than six hours ago and broken again: left as it is.
        Ok(crate::index::StoreCheck::RebuiltRecently) => {
            detail.insert("rebuild_skipped".into(), json!("recent"));
        }
        Ok(crate::index::StoreCheck::Ready | crate::index::StoreCheck::Unavailable) => {}
        Err(e) => error = Some(e),
    }
    // After a rebuild the next crawl must be a full one: the crawl state's
    // watermark and mirrors are cleared once no crawl is alive to write
    // them back.
    if let Err(e) = crate::index::clear_crawl_state_after_rebuild() {
        error = error.or(Some(e));
    }
    let (seen, read) = read_crawl_state_file(&data);
    // A crawl state whose content has stayed bad for an interval is moved
    // aside (dec-bj7vt1): this tick still reads it as `unknown` and starts
    // nothing, and the next one reads `never_run`, a full crawl. One the
    // system would not read this time is `unknown` too, and stays.
    if look_after_unreadable(&data, read, now) {
        detail.insert("crawl_state_moved_aside".into(), json!(true));
    }
    let crawler_alive = crate::index::crawl_running();
    let silent = silent_failures(&seen, crawler_alive);
    let cap_ms = backoff_cap_ms();
    // The crawl worker first (dec-2bv5fr): an install that ended is judged
    // now, so the failure count the gates read below includes it.
    let worker = crate::helper::crawl_worker_state(&data);
    let (install_pending, install_alive) = install_child(&data);
    let install_ended = install_pending && !install_alive;
    let settled = install_step(
        worker,
        install_alive,
        install_ended,
        false,
        InstallBook::load(),
        now,
        cap_ms,
    );
    settled.book.store();
    if install_ended {
        let _ = std::fs::remove_file(install_pid_path(&data));
    }
    // A first try (int-02pcn1) is not held by a failure count an older bite
    // left: no heartbeat records a start, and this process has made none
    // (its own memory covers a heartbeat it could not write).
    let first = first_try(read_heartbeat(&heartbeat_path()).as_ref()) && last_spawn_ms().is_none();
    let failures = failures_for_gating(
        seen.failures,
        silent.saturating_add(settled.book.failures),
        first,
    );
    let input = TickInput {
        crawl_state: &seen.state,
        bulk_job: seen.bulk,
        crawler_alive,
        last_completed_ms: seen.last_completed_ms,
        backfill_pending: backfill_pending(&seen),
        updated_at_ms: seen.updated_at_ms,
        now_ms: now,
        failures,
        failure_backoff_ms: cap_ms,
        staged: crate::index::staged_batches(),
        last_spawn_ms: last_spawn_ms(),
        blocked_reason: seen.reason.as_deref(),
        access_granted_ms: read_access_granted(&access_granted_path()),
    };
    let plan = decide(&input);
    if stopped() {
        return Tick::Stopped;
    }

    let mut crawl_pid: Option<u32> = None;
    let mut crawl_left = false;
    let mut stopped_early = false;
    let mut crawl_started_ms = last_spawn_ms();

    // Two crawls side by side rest on process state, never on the clock
    // (int-gmrvvh#ac2): `decide` never spawns beside a crawler the pidfile
    // names and the process table shows alive, and `spawn_crawl` looks
    // again under `.spawn.lock`, an flock one spawner holds at a time. A
    // clock step moves only the gates that space crawls one after another.
    //
    // The one window left: a daemon killed between `spawn_crawl`'s
    // `Command::spawn` and its write of `crawl.pid`. The worker runs on,
    // in a process group of its own, but nothing names it; the kernel
    // drops the spawn lock with the dead daemon, so the next daemon finds
    // no pidfile and starts a second crawl beside it. Closing it needs the
    // worker to hold a lock of its own (asm-hhcsx2).
    //
    // The worker a crawl runs must be the one this bite builds: when it is
    // missing or another bite's, the tick starts `bite install-helper
    // --force` instead (when the ladder lets it), and no crawl until a
    // later tick finds the worker ready.
    let mut install = install_step(
        worker,
        install_alive,
        false,
        plan.spawn,
        settled.book,
        now,
        cap_ms,
    );
    if install.start {
        if let Err(e) = start_install(&data) {
            install.book = InstallBook {
                failures: install.book.failures.saturating_add(1),
                last_ms: Some(now),
            };
            install.word = Some("failed");
            error = Some(e);
        }
    }
    install.book.store();
    if let Some(word) = install.word {
        detail.insert("install".into(), json!(word));
    }
    if plan.spawn && worker == crate::helper::WorkerState::Ready {
        match crate::index::spawn_crawl(&json!({})) {
            Ok(started) if started["started"].as_bool() == Some(true) => {
                let pid = started["pid"].as_u64().unwrap_or(0) as u32;
                crawl_pid = Some(pid);
                detail.insert("crawl_pid".into(), json!(pid));
                // Batches staged before this spawn went in with it; on a
                // loaded machine a crawl that finishes at once is among
                // them.
                if let Some(report) = started.get("ingested") {
                    detail.insert("ingested_at_start".into(), report.clone());
                }
                // Now it is a crawl to account for: the worker is running
                // and its pidfile written. An attempt that started nothing
                // (no worker installed, a lock that cannot be written) is
                // not, and spaces nothing but its own tick.
                crawl_started_ms = Some(now);
                remember_start(crawl_started_ms);
                // A crawl that finishes at once is ingested by this same
                // tick; a longer one is left running for later ticks.
                match wait_until(|| crawl_has_exited(pid), CRAWL_WAIT_MS, CRAWL_WAIT_STEP_MS) {
                    WaitOutcome::Satisfied => crawl_left = true,
                    WaitOutcome::TimedOut => {}
                    WaitOutcome::Stopped => stopped_early = true,
                }
            }
            // Another process started a crawl first: this tick watches it.
            Ok(_) => {}
            Err(e) => error = Some(e.to_string()),
        }
    }
    // A stop before anything started writes nothing: the previous
    // heartbeat stands, whole. After a crawl was started the tick ends at
    // the next step and says what it did, so that start is on disk.
    if stopped() && crawl_pid.is_none() {
        return Tick::Stopped;
    }

    let errors_before = crate::index::index_error_count();
    // Starting a crawl ingests what was staged before it, so a tick that
    // started one ingests again only when that crawl has already left.
    let mut batches = 0;
    let ingest_now = (crawl_left || (crawl_pid.is_none() && plan.ingest))
        && since_last_ingest_ms() >= crate::index::AUTO_INGEST_THROTTLE_MS;
    if !stopped() && error.is_none() && ingest_now && crate::index::staged_batches() > 0 {
        remember_ingest();
        match ingest_before_giving_up() {
            Ok(report) => {
                batches = report["batches_ingested"].as_u64().unwrap_or(0) as usize;
                detail.insert("ingest".into(), report);
            }
            Err(e) => error = Some(e),
        }
    }

    // Fold the full-text index when no crawl is running and rows wait for
    // it: a crawl that outlives this tick's wait is ingested by a later
    // tick while it runs, so the fold cannot ride on the spawn or the
    // ingest. `with_index` does the fold once the crawl has settled.
    // Nothing pending costs one small read.
    let no_crawl_running = !crate::index::crawl_running();
    if !stopped() && error.is_none() && no_crawl_running && crate::index::fts_refresh_pending() {
        if let Err(e) = crate::index::with_index(|_| Ok::<(), BiteError>(())) {
            error = Some(e.to_string());
        }
    }

    // The fold and the ingest record their own failures without failing
    // the call. A tick that ran them says so, instead of reporting itself
    // clean while rows stay unfolded.
    let background = crate::index::index_errors_since(errors_before);
    if !background.is_empty() {
        detail.insert("background_errors".into(), json!(background));
        error = error.or_else(|| background.last().cloned());
    }
    if let Some(e) = &error {
        detail.insert("error".into(), json!(e));
    }
    let alive_after = crate::index::crawl_running();
    Tick::Done(TickDone {
        beat: Heartbeat {
            last_tick_ms: crate::index::now_ms(),
            action: action_of(crawl_pid.is_some(), batches, alive_after),
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            crawl_started_ms,
            silent_failures: silent,
            detail: Value::Object(detail),
            by_launchd: Some(BY_LAUNCHD.load(Ordering::SeqCst)),
            install_failures: install.book.failures,
            install_last_ms: install.book.last_ms,
            unreadable_since_ms: unreadable_since_ms(),
        },
        clean: error.is_none(),
        stopped_early,
    })
}

/// What identifies a file on disk: where it is and when it was last
/// written. Another file, or the same path written again, has another
/// identity. Read through `file_identity`, compared with `bite_on_disk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
}

/// The identity of the file at `path`, following a symlink as a process
/// start does.
pub fn file_identity(path: &std::path::Path) -> std::io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
    })
}

/// What the bite on disk is, next to the one this daemon started from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDisk {
    /// This daemon never learned what it started from: nothing to compare.
    Unknown,
    /// Gone, and nothing took its place. There is no new bite to start,
    /// and launchd would fail to relaunch one every few seconds, so a
    /// daemon whose bite was deleted keeps running.
    Missing,
    /// The same file.
    Same,
    /// Another file: a newer bite was installed in its place.
    Replaced,
}

/// Pure. A read that fails for any reason other than a missing file (a
/// busy volume, a moment of `EACCES`) is no verdict: `Unknown`, and the
/// next tick asks again.
pub fn bite_on_disk(started: Option<FileIdentity>, now: std::io::Result<FileIdentity>) -> OnDisk {
    match (started, now) {
        (None, _) => OnDisk::Unknown,
        (Some(_), Err(e)) if e.kind() == std::io::ErrorKind::NotFound => OnDisk::Missing,
        (Some(_), Err(_)) => OnDisk::Unknown,
        (Some(started), Ok(now)) if started == now => OnDisk::Same,
        (Some(_), Ok(_)) => OnDisk::Replaced,
    }
}

/// The files this daemon started from, to notice a change in any of them
/// (see `step_aside`): its executable, and the path it was started by
/// when that is another absolute path. On Linux `current_exe` is
/// `/proc/self/exe`, with symlinks resolved, so a package manager's
/// `bin/bite` is only in the second; on macOS the two are one. Pure but
/// for `read`, which is passed in so the rule is a test.
pub fn started_from(
    exe: Option<std::path::PathBuf>,
    started_by: Option<std::ffi::OsString>,
    read: &dyn Fn(&std::path::Path) -> std::io::Result<FileIdentity>,
) -> Vec<(std::path::PathBuf, FileIdentity)> {
    let by_name = started_by
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute() && Some(path) != exe.as_ref());
    exe.into_iter()
        .chain(by_name)
        .filter_map(|path| read(&path).ok().map(|identity| (path, identity)))
        .collect()
}

/// How many daemons in a row may step aside before any of them ticked
/// before the check is left alone for the next one. On a filesystem that
/// reports unstable file numbers every daemon would read its bite as
/// replaced at once, and launchd would restart the indexer every few
/// seconds for good.
pub const MAX_STEP_ASIDES: u64 = 3;

/// What the heartbeat before this one says about stepping aside, read
/// before it is replaced.
fn previous_step_asides() -> u64 {
    read_heartbeat(&heartbeat_path())
        .and_then(|beat| beat.detail.get("stepped_aside")?.get("count")?.as_u64())
        .unwrap_or(0)
}

/// The first of the files this daemon started from that is another file
/// now. Pure but for `read`, which is passed in so the rule is a test.
pub fn replaced(
    started_from: &[(std::path::PathBuf, FileIdentity)],
    read: &dyn Fn(&std::path::Path) -> std::io::Result<FileIdentity>,
) -> Option<std::path::PathBuf> {
    started_from.iter().find_map(|(path, identity)| {
        (bite_on_disk(Some(*identity), read(path)) == OnDisk::Replaced).then(|| path.clone())
    })
}

/// How a daemon that stepped aside exits: cleanly, so a supervisor that
/// restarts it does; under `--once`, as one stopped before its tick.
pub fn stepped_aside_exit(once: bool) -> i32 {
    if once {
        3
    } else {
        0
    }
}

/// This tick is the daemon's last: the bite on disk at `path` is another
/// file. A daemon runs the code it started with, so an upgraded `bite` is
/// not in use until the old daemon makes way, and launchd (`KeepAlive`)
/// starts the new one at once. The heartbeat says what happened, counts
/// it (`count`, so three in a row are recognised), and names the version
/// that wrote it; it names no path, because `index_status` hands `detail`
/// to every client. What the next daemon inherits from it, the last start
/// and the silent failures, passes through untouched. The path is said on
/// stdout, for whoever runs the daemon by hand.
fn step_aside(path: &std::path::Path, count: u64) -> Value {
    let version = env!("CARGO_PKG_VERSION").to_string();
    let beat = Heartbeat {
        last_tick_ms: crate::index::now_ms(),
        action: Action::None,
        pid: std::process::id(),
        version: version.clone(),
        crawl_started_ms: last_spawn_ms(),
        silent_failures: SILENT_FAILURES.load(Ordering::SeqCst),
        detail: json!({
            "stepped_aside": {
                "reason": "the bite on disk is not the one this daemon started from",
                "count": count,
            },
        }),
        by_launchd: Some(BY_LAUNCHD.load(Ordering::SeqCst)),
        install_failures: InstallBook::load().failures,
        install_last_ms: InstallBook::load().last_ms,
        unreadable_since_ms: unreadable_since_ms(),
    };
    if let Err(e) = write_heartbeat(&beat) {
        // The reason to go stands whatever this says.
        eprintln!("bite daemon: cannot write the heartbeat: {e}");
    }
    json!({ "program": path.display().to_string(), "version": version })
}

/// Who holds the data dir's daemon lock.
enum DaemonLock {
    /// This process does, until it exits.
    Held,
    /// Another `bite daemon run` does.
    HeldElsewhere(u64),
}

/// Take the single-instance lock `<data dir>/.daemon.lock`. The kernel
/// drops it when the holder dies, so a crashed daemon leaves no stale
/// lock behind. Once it holds the lock, the holder writes its pid into
/// the file, so a second copy can name it.
///
/// Only a plain file is locked: the open refuses to follow a symlink (the
/// holder truncates the file and writes its pid into it, so a planted
/// link must not aim that at something else), and anything but a plain
/// file is refused. A lock another account left behind (one
/// `sudo bite daemon run`) would keep every later run out for good, so
/// it is replaced: the directory is this user's.
fn take_daemon_lock() -> Result<DaemonLock, BiteError> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::OpenOptionsExt;

    let data_dir = bite_core::config::data_dir();
    // Root over an account's data dir leaves root-owned files (this lock,
    // the heartbeat, or the data dir itself when root gets there first)
    // that the account's own daemon can never write. With `sudo` keeping
    // the user's HOME there may be no data dir yet, so the folder it would
    // go in is looked at too, before anything is created.
    // SAFETY: `geteuid` only reads the process's effective user id.
    let over_another_account =
        owned_by_someone_else(&data_dir) || data_dir.parent().is_some_and(owned_by_someone_else);
    if unsafe { libc::geteuid() } == 0 && over_another_account {
        return Err(cli_error(format!(
            "refusing to run as root over another account's data dir: {}",
            data_dir.display()
        )));
    }
    bite_core::fsops::ensure_private_dir(&data_dir)
        .map_err(|e| cli_error(format!("cannot create the data dir: {e}")))?;
    let path = data_dir.join(".daemon.lock");
    let not_a_plain_file = || {
        cli_error(format!(
            "{} is not a plain file, so it cannot be the daemon lock",
            path.display()
        ))
    };
    let ours = std::process::id();
    let open = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
    };
    let mut file = match open() {
        Ok(file) => file,
        Err(e)
            if e.kind() == std::io::ErrorKind::PermissionDenied && owned_by_someone_else(&path) =>
        {
            std::fs::remove_file(&path).map_err(|e| {
                cli_error(format!(
                    "cannot replace the daemon lock another account left: {e}"
                ))
            })?;
            open().map_err(|e| {
                cli_error(format!(
                    "cannot open the daemon lock {}: {e}",
                    path.display()
                ))
            })?
        }
        Err(e) => {
            return Err(cli_error(format!(
                "cannot open the daemon lock {}: {e}",
                path.display()
            )));
        }
    };
    if !file
        .metadata()
        .map_err(|e| cli_error(format!("cannot read the daemon lock: {e}")))?
        .file_type()
        .is_file()
    {
        return Err(not_a_plain_file());
    }
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {}
        // Held by a live daemon. Anything else (a filesystem without
        // flock) is a failure to lock, not another daemon.
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
            // The pid in the file is the holder's only if that process is
            // up: a crashed holder's pid stays there until the next one
            // truncates the file.
            let holder = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
                .filter(|pid| {
                    // a real pid: pids run well past sixteen bits
                    i32::try_from(*pid).is_ok() && *pid > 0 && crate::index::pid_alive(*pid as i32)
                })
                .unwrap_or(0);
            return Ok(DaemonLock::HeldElsewhere(holder));
        }
        Err(e) => return Err(cli_error(format!("cannot lock the daemon lock: {e}"))),
    }
    // The lock is what matters; a holder that cannot write its pid still
    // holds it.
    if file.set_len(0).is_ok() {
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.write_all(format!("{ours}\n").as_bytes());
        let _ = file.sync_all();
    }
    *DAEMON_LOCK.lock().unwrap() = Some(file);
    Ok(DaemonLock::Held)
}

/// Does a file at `path` belong to an account other than the one running?
fn owned_by_someone_else(path: &std::path::Path) -> bool {
    // SAFETY: `geteuid` only reads the process's effective user id.
    use std::os::unix::fs::MetadataExt;
    let euid = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(path)
        .map(|meta| meta.uid() != euid)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;
    const DAY: i64 = 24 * HOUR;
    const DAY_MS: u64 = 24 * 3_600_000;
    const NOW: u64 = 1_800_000_000_000;

    /// An epoch-ms stamp `ago` before NOW; a negative `ago` is after it.
    fn stamp(ago: i64) -> Option<u64> {
        Some((NOW as i64 - ago) as u64)
    }

    /// int-wnwg1w#ac6: when the `bite` on disk is not the one the daemon
    /// started (version or content differs), the daemon can tell, and can
    /// tell that from the same file, from a deleted one and from knowing
    /// nothing.
    #[test]
    fn a_replaced_bite_is_told_from_the_same_one_from_none_and_from_a_deleted_one() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bite");
        std::fs::write(&path, "one").expect("write the bite");
        let started = file_identity(&path).expect("the bite's identity");

        assert_eq!(
            bite_on_disk(Some(started), file_identity(&path)),
            OnDisk::Same
        );

        // Written again in place.
        std::fs::write(&path, "one, and more").expect("rewrite the bite");
        assert_eq!(
            bite_on_disk(Some(started), file_identity(&path)),
            OnDisk::Replaced
        );

        // Another file renamed over it, the way an installer does it.
        let started = file_identity(&path).expect("the second identity");
        let newer = dir.path().join("bite.new");
        std::fs::copy(&path, &newer).expect("a copy of the same bytes");
        std::fs::rename(&newer, &path).expect("put it in the bite's place");
        assert_eq!(
            bite_on_disk(Some(started), file_identity(&path)),
            OnDisk::Replaced,
            "the same bytes in another file are another bite"
        );

        // Deleted, with nothing in its place.
        std::fs::remove_file(&path).expect("delete the bite");
        assert_eq!(
            bite_on_disk(Some(started), file_identity(&path)),
            OnDisk::Missing
        );

        // Knowing nothing, or unable to read now.
        assert_eq!(bite_on_disk(None, file_identity(&path)), OnDisk::Unknown);
        let refused = Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(bite_on_disk(Some(started), refused), OnDisk::Unknown);
    }

    /// int-wnwg1w#ac6: the daemon exits at its next tick, cleanly, so
    /// launchd starts the new one; a `--once` that never got to its tick
    /// exits as one that was stopped.
    #[test]
    fn a_daemon_that_stepped_aside_exits_cleanly() {
        assert_eq!(stepped_aside_exit(false), 0);
        assert_eq!(stepped_aside_exit(true), 3);
    }

    /// int-wnwg1w#ac6: the files watched are the executable and, when it
    /// is another absolute path, the one it was started by; a relative
    /// one is ignored.
    #[test]
    fn the_files_watched_are_the_executable_and_the_absolute_name_it_was_started_by() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = dir.path().join("bite");
        let link = dir.path().join("bin").join("bite");
        std::fs::write(&exe, "one").expect("the executable");
        std::fs::create_dir_all(link.parent().expect("bin")).expect("bin dir");
        std::os::unix::fs::symlink(&exe, &link).expect("the link it was started by");
        let names = |started_by: Option<&str>| {
            started_from(
                Some(exe.clone()),
                started_by.map(std::ffi::OsString::from),
                &file_identity,
            )
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>()
        };
        assert_eq!(names(None), vec![exe.clone()]);
        assert_eq!(
            names(Some(exe.to_str().unwrap())),
            vec![exe.clone()],
            "the same path, however it was started by, is one file"
        );
        assert_eq!(
            names(Some("bite")),
            vec![exe.clone()],
            "a relative name is no path to watch"
        );
        assert_eq!(
            names(Some(link.to_str().unwrap())),
            vec![exe.clone(), link.clone()],
            "another absolute path is watched too"
        );
    }

    /// int-wnwg1w#ac6: a change in either file the daemon started from
    /// makes it step aside, and it names that one; a file that was
    /// deleted does not.
    #[test]
    fn a_change_in_either_file_the_daemon_started_from_counts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = dir.path().join("bite");
        let link = dir.path().join("bin").join("bite");
        std::fs::write(&exe, "one").expect("the executable");
        std::fs::create_dir_all(link.parent().expect("bin")).expect("bin dir");
        std::os::unix::fs::symlink(&exe, &link).expect("the link it was started by");
        let started = vec![
            (exe.clone(), file_identity(&exe).expect("read")),
            (link.clone(), file_identity(&link).expect("read")),
        ];
        assert_eq!(replaced(&started, &file_identity), None);

        // The link now leads to another file.
        let newer = dir.path().join("bite.new");
        std::fs::write(&newer, "two").expect("a new file");
        let staging = dir.path().join("bin").join("staging");
        std::os::unix::fs::symlink(&newer, &staging).expect("a new link");
        std::fs::rename(&staging, &link).expect("retarget the link");
        assert_eq!(
            replaced(&started, &file_identity),
            Some(link.clone()),
            "the path the daemon was started by is the one named"
        );

        // Deleted, with nothing in its place: no change that matters.
        std::fs::remove_file(&link).expect("delete the link");
        assert_eq!(replaced(&started, &file_identity), None);
    }

    /// One row: what the tick read, and what it should do. Unnamed fields
    /// take the quiet defaults: not a bulk job, no crawler alive, no
    /// failures, a day's backoff cap, nothing staged, no ingest, no crawl
    /// started by this process.
    struct Case {
        name: &'static str,
        state: &'static str,
        bulk: bool,
        alive: bool,
        /// `mail_completed_at`, as ms before NOW (negative: after it).
        completed_ago: Option<i64>,
        /// crawl-state `updated_at`, as ms before NOW (negative: after it).
        updated_ago: Option<i64>,
        failures: u64,
        backoff_cap_ms: u64,
        staged: usize,
        /// When this process last started a crawl, as ms before NOW.
        started_ago: Option<i64>,
        /// The Mail backfill has windows left (dec-0s3jhm).
        backfill_pending: bool,
        /// No daemon has started a crawl on this install yet (int-02pcn1):
        /// `failures` (the crawl state's counter) reaches the gates through
        /// `failures_for_gating`, as a tick passes it.
        first_try: bool,
        spawn: bool,
        ingest: bool,
    }

    impl Case {
        fn new(
            name: &'static str,
            state: &'static str,
            completed_ago: Option<i64>,
            updated_ago: Option<i64>,
            spawn: bool,
        ) -> Self {
            Case {
                name,
                state,
                bulk: false,
                alive: false,
                completed_ago,
                updated_ago,
                failures: 0,
                backoff_cap_ms: DAY_MS,
                staged: 0,
                started_ago: None,
                backfill_pending: false,
                first_try: false,
                spawn,
                ingest: false,
            }
        }

        fn first_try(mut self) -> Self {
            self.first_try = true;
            self
        }

        fn backfill_pending(mut self) -> Self {
            self.backfill_pending = true;
            self
        }

        fn bulk(mut self) -> Self {
            self.bulk = true;
            self
        }

        fn alive(mut self) -> Self {
            self.alive = true;
            self
        }

        fn failures(mut self, failures: u64) -> Self {
            self.failures = failures;
            self
        }

        fn backoff_cap(mut self, cap_ms: u64) -> Self {
            self.backoff_cap_ms = cap_ms;
            self
        }

        fn staged(mut self, staged: usize) -> Self {
            self.staged = staged;
            self.ingest = true;
            self
        }

        fn started(mut self, started_ago: i64) -> Self {
            self.started_ago = Some(started_ago);
            self
        }
    }

    /// int-ahed10#ac3: the tick decision is a pure function of what a tick
    /// read, the crawl state, whether a crawler is alive, the last
    /// completed watermark, the time and the consecutive failures, with
    /// the staged batch count, the backoff cap and this process's last
    /// start beside them, and with no process, clock or data dir.
    ///
    /// int-gmrvvh#ac6: a pending backfill starts one crawl after another,
    /// spaced like any other and never held by the watermark; the failure
    /// backoff, the own start and a block still hold it.
    ///
    /// int-02pcn1#ac1: before any daemon has started a crawl on this install,
    /// the crawl state's `failures` (34, as 0.3.0 left them, and 5) hold no
    /// crawl: it starts once the spacing lets it, and the spacing and the
    /// watermark still hold it. Once a start is recorded the same counts
    /// hold it by the backoff, as before.
    #[test]
    fn decide_table() {
        let cases = [
            Case::new("never run, nothing alive: crawl", "never_run", None, None, true),
            Case::new(
                "watermark 15 minutes less a millisecond old, no other stamp: wait",
                "done",
                Some(15 * MIN - 1),
                None,
                false,
            ),
            Case::new(
                "watermark exactly 15 minutes old, no other stamp: crawl",
                "done",
                Some(15 * MIN),
                None,
                true,
            ),
            Case::new(
                "completed a minute ago: wait",
                "done",
                Some(MIN),
                Some(MIN),
                false,
            ),
            Case::new(
                "completed 14 minutes ago: wait",
                "done",
                Some(14 * MIN),
                Some(14 * MIN),
                false,
            ),
            Case::new(
                "completed 15 minutes less a millisecond ago: still wait",
                "done",
                Some(15 * MIN - 1),
                Some(15 * MIN - 1),
                false,
            ),
            Case::new(
                "completed exactly 15 minutes ago: crawl",
                "done",
                Some(15 * MIN),
                Some(15 * MIN),
                true,
            ),
            Case::new(
                "a crawler is alive and the index is stale: never a second crawl",
                "running",
                Some(9 * HOUR),
                Some(MIN),
                false,
            )
            .alive(),
            Case::new(
                "a crawler is alive and batches are staged: ingest only",
                "running",
                Some(9 * HOUR),
                Some(MIN),
                false,
            )
            .alive()
            .staged(2),
            Case::new(
                "left running, no crawler alive, a minute ago over a stale watermark: wait, it may only just have died",
                "running",
                Some(9 * HOUR),
                Some(MIN),
                false,
            ),
            Case::new(
                "left running, no crawler alive, 15 minutes less a millisecond ago: still wait",
                "running",
                Some(9 * HOUR),
                Some(15 * MIN - 1),
                false,
            ),
            Case::new(
                "left running, no crawler alive, exactly 15 minutes ago over a stale watermark: crawl",
                "running",
                Some(9 * HOUR),
                Some(15 * MIN),
                true,
            ),
            Case::new(
                "left waiting for Mail, no crawler alive, 15 minutes ago over a stale watermark: crawl",
                "waiting_mail",
                Some(9 * HOUR),
                Some(15 * MIN),
                true,
            ),
            Case::new(
                "cancelled a minute ago: held for one interval",
                "cancelled",
                Some(2 * HOUR),
                Some(MIN),
                false,
            ),
            Case::new(
                "cancelled 15 minutes less a millisecond ago: still held",
                "cancelled",
                Some(2 * HOUR),
                Some(15 * MIN - 1),
                false,
            ),
            Case::new(
                "cancelled exactly 15 minutes ago: the hold is over",
                "cancelled",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            ),
            Case::new(
                "cancelled with batches staged a minute ago: no crawl, ingest anyway",
                "cancelled",
                Some(2 * HOUR),
                Some(MIN),
                false,
            )
            .staged(1),
            Case::new(
                "cancelled with no timestamp: one early try beats a hold that never ends",
                "cancelled",
                Some(2 * HOUR),
                None,
                true,
            ),
            Case::new(
                "cancelled a minute ago after five failures: the cancel still holds one interval",
                "cancelled",
                Some(2 * HOUR),
                Some(MIN),
                false,
            )
            .failures(5),
            Case::new(
                "cancelled 20 minutes ago after five failures: the hold is over, a cancel is never held for the backoff",
                "cancelled",
                Some(2 * HOUR),
                Some(20 * MIN),
                true,
            )
            .failures(5),
            Case::new(
                "cancelled 20 minutes ago after nine failures: the same, one interval",
                "cancelled",
                Some(2 * HOUR),
                Some(20 * MIN),
                true,
            )
            .failures(9),
            Case::new(
                "cancelled 20 minutes ago after seven failures, a crawl started here ten minutes ago: the start still spaces",
                "cancelled",
                Some(2 * HOUR),
                Some(20 * MIN),
                false,
            )
            .failures(7)
            .started(10 * MIN),
            Case::new(
                "cancelled with a timestamp a minute ahead (the clock stepped back): held",
                "cancelled",
                Some(2 * HOUR),
                Some(-MIN),
                false,
            ),
            Case::new(
                "cancelled with a timestamp an hour ahead: still held, a cancel is not voided by a clock that stepped back",
                "cancelled",
                Some(2 * HOUR),
                Some(-HOUR),
                false,
            ),
            Case::new(
                "cancelled with a timestamp two days ahead: a wrong clock, past any backoff, nothing to hold on",
                "cancelled",
                Some(2 * HOUR),
                Some(-2 * DAY),
                true,
            ),
            Case::new(
                "failed a minute ago over a stale watermark: wait, not every tick",
                "failed",
                Some(2 * HOUR),
                Some(MIN),
                false,
            ),
            Case::new(
                "failed 15 minutes ago over a stale watermark: retry",
                "failed",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            ),
            Case::new(
                "four failures, the last an hour ago: still eager",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .failures(4),
            Case::new(
                "five failures, the last 14 minutes ago: not yet",
                "failed",
                Some(2 * HOUR),
                Some(14 * MIN),
                false,
            )
            .failures(5),
            Case::new(
                "five failures, the last exactly 15 minutes ago: the first backoff step is the interval, retry",
                "failed",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            )
            .failures(5),
            Case::new(
                "six failures, the last 20 minutes ago: backed off, the step is now thirty minutes",
                "failed",
                Some(2 * HOUR),
                Some(20 * MIN),
                false,
            )
            .failures(6),
            Case::new(
                "six failures, the last exactly 30 minutes ago: retry",
                "failed",
                Some(2 * HOUR),
                Some(30 * MIN),
                true,
            )
            .failures(6),
            Case::new(
                "seven failures, the last an hour less a millisecond ago: backed off",
                "failed",
                Some(2 * HOUR),
                Some(HOUR - 1),
                false,
            )
            .failures(7),
            Case::new(
                "seven failures, the last exactly an hour ago: retry",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .failures(7),
            Case::new(
                "ten failures, the last eight hours ago: retry",
                "failed",
                Some(30 * HOUR),
                Some(8 * HOUR),
                true,
            )
            .failures(10),
            Case::new(
                "twelve failures, the last 23 hours ago: backed off, the cap is a day",
                "failed",
                Some(30 * HOUR),
                Some(23 * HOUR),
                false,
            )
            .failures(12),
            Case::new(
                "twelve failures, the last exactly a day ago: retry",
                "failed",
                Some(30 * HOUR),
                Some(DAY),
                true,
            )
            .failures(12),
            Case::new(
                "forty failures, the last a day ago: the cap holds",
                "failed",
                Some(30 * HOUR),
                Some(DAY),
                true,
            )
            .failures(40),
            Case::new(
                "nine failures with a ten-minute cap, the last 15 minutes ago: the cap wins, retry",
                "failed",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            )
            .failures(9)
            .backoff_cap(10 * MIN as u64),
            Case::new(
                "five failures with a timestamp an hour ahead (a clock that was wrong): held",
                "failed",
                Some(2 * HOUR),
                Some(-HOUR),
                false,
            )
            .failures(5),
            Case::new(
                "five failures with nothing to count from: one try, bounded by the spacing",
                "failed",
                Some(2 * HOUR),
                None,
                true,
            )
            .failures(5),
            Case::new(
                "five failures with batches staged: no crawl, ingest anyway",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                false,
            )
            .failures(9)
            .staged(1),
            Case::new(
                "six failures under a bulk job's state an hour ago, nothing started here: one try",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .bulk()
            .failures(6),
            Case::new(
                "six failures under a bulk job's state written an hour ago, a crawl started here 20 minutes ago: backed off from the start, not the bulk stamp",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                false,
            )
            .bulk()
            .failures(6)
            .started(20 * MIN),
            Case::new(
                "six failures under a bulk job's state, a crawl started here exactly 30 minutes ago: one more try",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .bulk()
            .failures(6)
            .started(30 * MIN),
            Case::new(
                "a bulk job's state a minute old over a stale watermark: held, Mail is busy with it",
                "done",
                Some(2 * HOUR),
                Some(MIN),
                false,
            )
            .bulk(),
            Case::new(
                "a bulk job's state an hour old over a stale watermark, three failures: crawl",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .bulk()
            .failures(3),
            Case::new(
                "six failures written since this process's last start a day ago: backed off from that failure",
                "failed",
                Some(30 * HOUR),
                Some(20 * MIN),
                false,
            )
            .failures(6)
            .started(DAY + HOUR),
            Case::new(
                "six failures older than this process's last start an hour ago: counted from the start",
                "failed",
                Some(30 * HOUR),
                Some(DAY),
                true,
            )
            .failures(6)
            .started(HOUR),
            Case::new(
                "a crawl started a minute ago died before writing state: not again at once",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                false,
            )
            .started(MIN),
            Case::new(
                "a crawl that died before writing state, started exactly 15 minutes ago: crawl",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                true,
            )
            .started(15 * MIN),
            Case::new(
                "a start stamped a minute ahead (the clock stepped back): held",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                false,
            )
            .started(-MIN),
            Case::new(
                "a start stamped an hour ahead: still held",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                false,
            )
            .started(-HOUR),
            Case::new(
                "watermark a minute ahead (a clock step): never due",
                "done",
                Some(-MIN),
                Some(HOUR),
                false,
            ),
            Case::new(
                "watermark exactly 15 minutes ahead: never due",
                "done",
                Some(-15 * MIN),
                Some(HOUR),
                false,
            ),
            Case::new(
                "watermark 15 minutes and a millisecond ahead (a clock that was wrong): as good as missing",
                "done",
                Some(-15 * MIN - 1),
                Some(HOUR),
                true,
            ),
            Case::new(
                "the crawl state cannot be read: no crawl",
                "unknown",
                None,
                None,
                false,
            ),
            Case::new(
                "the crawl state cannot be read and batches are staged: ingest anyway",
                "unknown",
                None,
                None,
                false,
            )
            .staged(1),
            // The backfill (dec-0s3jhm). The stamps are set apart so the
            // gates can be told apart: the watermark younger than the last
            // word.
            Case::new(
                "done, watermark five minutes old, last word 15 minutes ago, backfill pending: crawl, the watermark does not hold it",
                "done",
                Some(5 * MIN),
                Some(15 * MIN),
                true,
            )
            .backfill_pending(),
            Case::new(
                "done, watermark five minutes old, last word 15 minutes ago, backfill complete: the watermark holds, as before",
                "done",
                Some(5 * MIN),
                Some(15 * MIN),
                false,
            ),
            Case::new(
                "done a minute ago with a fresh watermark, backfill pending: the spacing holds",
                "done",
                Some(MIN),
                Some(MIN),
                false,
            )
            .backfill_pending(),
            Case::new(
                "done 15 minutes less a millisecond ago, backfill pending: still spaced",
                "done",
                Some(MIN),
                Some(15 * MIN - 1),
                false,
            )
            .backfill_pending(),
            Case::new(
                "backfill pending, a crawl started here a minute ago died before writing: the own start holds",
                "done",
                Some(5 * MIN),
                Some(20 * MIN),
                false,
            )
            .backfill_pending()
            .started(MIN),
            Case::new(
                "six failures, the last 20 minutes ago, backfill pending: the backoff still holds",
                "failed",
                Some(5 * MIN),
                Some(20 * MIN),
                false,
            )
            .failures(6)
            .backfill_pending(),
            Case::new(
                "six failures, the last exactly 30 minutes ago, backfill pending: retry",
                "failed",
                Some(5 * MIN),
                Some(30 * MIN),
                true,
            )
            .failures(6)
            .backfill_pending(),
            Case::new(
                "blocked a minute ago, backfill pending: held for the block, as before",
                "blocked",
                Some(5 * MIN),
                Some(MIN),
                false,
            )
            .backfill_pending(),
            Case::new(
                "blocked 15 minutes ago, backfill pending: probed again, as before",
                "blocked",
                Some(5 * MIN),
                Some(15 * MIN),
                true,
            )
            .backfill_pending(),
            Case::new(
                "a crawler is alive, backfill pending: never a second crawl",
                "running",
                Some(5 * MIN),
                Some(20 * MIN),
                false,
            )
            .alive()
            .backfill_pending(),
            Case::new(
                "first try, 34 failures an older bite left, the last an hour ago: crawl",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "34 failures, the last an hour ago, after a start: backed off, a day",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                false,
            )
            .failures(34),
            Case::new(
                "first try, five failures an older bite left, the last 14 minutes ago: the spacing holds, as it does any state",
                "failed",
                Some(2 * HOUR),
                Some(14 * MIN),
                false,
            )
            .failures(5)
            .first_try(),
            Case::new(
                "first try, five failures, the last 15 minutes ago: crawl",
                "failed",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            )
            .failures(5)
            .first_try(),
            Case::new(
                "first try, 34 failures, the last a minute ago: the spacing still holds",
                "failed",
                Some(2 * HOUR),
                Some(MIN),
                false,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "first try, 34 failures under a crawl that completed five minutes ago: the watermark holds",
                "done",
                Some(5 * MIN),
                Some(20 * MIN),
                false,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "first try, 34 failures, no crawl state written: crawl",
                "failed",
                None,
                None,
                true,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "first try, 34 failures, cancelled a minute ago: the cancel's hold, as ever",
                "cancelled",
                Some(2 * HOUR),
                Some(MIN),
                false,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "first try, 34 failures under a block 15 minutes old: probed again, as ever",
                "blocked",
                Some(2 * HOUR),
                Some(15 * MIN),
                true,
            )
            .failures(34)
            .first_try(),
            Case::new(
                "nothing alive, nothing due, nothing staged: none",
                "done",
                Some(5 * MIN),
                Some(5 * MIN),
                false,
            ),
        ];
        for c in cases {
            let input = TickInput {
                crawl_state: c.state,
                bulk_job: c.bulk,
                crawler_alive: c.alive,
                last_completed_ms: c.completed_ago.and_then(stamp),
                backfill_pending: c.backfill_pending,
                updated_at_ms: c.updated_ago.and_then(stamp),
                now_ms: NOW,
                failures: failures_for_gating(c.failures, 0, c.first_try),
                failure_backoff_ms: c.backoff_cap_ms,
                staged: c.staged,
                last_spawn_ms: c.started_ago.and_then(stamp),
                blocked_reason: None,
                access_granted_ms: None,
            };
            assert_eq!(
                decide(&input),
                TickPlan {
                    spawn: c.spawn,
                    ingest: c.ingest
                },
                "{}",
                c.name
            );
        }
    }

    /// int-ahed10#ac3: the failure backoff doubles with each failure past
    /// the eager bound, from one interval up to the cap.
    /// One reading a tick could make, with nothing alive and nothing
    /// staged, for the gate and state tables.
    fn reading<'a>(
        state: &'a str,
        updated_at_ms: Option<u64>,
        last_completed_ms: Option<u64>,
    ) -> TickInput<'a> {
        TickInput {
            crawl_state: state,
            bulk_job: false,
            crawler_alive: false,
            last_completed_ms,
            backfill_pending: false,
            updated_at_ms,
            now_ms: 100_000_000,
            failures: 0,
            failure_backoff_ms: 24 * 3_600_000,
            staged: 0,
            last_spawn_ms: None,
            blocked_reason: None,
            access_granted_ms: None,
        }
    }

    /// int-qb8863#ac1, int-qb8863#ac2: the worker's retry cap and gap bound
    /// (`BackfillProgress.skipCap`, `BackfillSkips.maxGaps` in
    /// MailCrawler.swift) are the numbers the status reads with
    /// (`BACKFILL_SKIP_CAP`, `MAX_BACKFILL_GAPS`): a fence on the Swift
    /// source, so the two sides cannot drift.
    #[test]
    fn the_swift_retry_cap_and_gap_bound_equal_the_rust_constants() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("swift/Sources/BiteCrawlCore/MailCrawler.swift");
        let src = std::fs::read_to_string(&path).expect("MailCrawler.swift");
        let number = |name: &str| -> u64 {
            let needle = format!("public static let {name} = ");
            let mut found = src.match_indices(&needle);
            let (at, _) = found
                .next()
                .unwrap_or_else(|| panic!("`{needle}` in MailCrawler.swift"));
            assert!(found.next().is_none(), "`{needle}` once");
            let digits: String = src[at + needle.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits
                .parse()
                .unwrap_or_else(|_| panic!("a number after `{needle}`"))
        };
        assert_eq!(number("skipCap"), BACKFILL_SKIP_CAP, "skipCap");
        assert_eq!(number("maxGaps"), MAX_BACKFILL_GAPS as u64, "maxGaps");
    }

    /// int-20h904#ac3: a finished disk pass (dec-nnrtcj) writes `done`, its
    /// watermark, `mail_source: disk` and no backfill key: the backfill reads
    /// complete, so the next pass waits for the watermark like any complete
    /// one. A disk pass the row budget cut short restarts the cursor at its
    /// stamp (`backfill_complete: false`) and reads pending. `mail_source`
    /// changes neither.
    #[test]
    fn a_disk_pass_with_no_backfill_keys_reads_complete_and_a_budget_cut_one_pending() {
        let at = 1_765_000_000_000u64;
        let disk = json!({ "state": "done", "mail_completed_at": at, "mail_source": "disk" });
        let seen = seen_from_state(Some(&disk));
        assert!(seen.terminal);
        assert_eq!(seen.last_completed_ms, Some(at));
        assert!(!backfill_pending(&seen), "complete with no key");
        let mut cut = disk.clone();
        cut["backfill_edge_ms"] = json!(at);
        cut["backfill_complete"] = json!(false);
        assert!(
            backfill_pending(&seen_from_state(Some(&cut))),
            "the row budget"
        );
        for source in [json!("apple_events"), json!(null), json!("other")] {
            let mut state = disk.clone();
            state["mail_source"] = source.clone();
            assert!(
                !backfill_pending(&seen_from_state(Some(&state))),
                "{source}"
            );
        }
    }

    /// int-qb8863#ac2: the backfill's gaps and the retry cap's count are
    /// read the way the worker writes them (dec-aqxk9y): an absent key is no
    /// gap and no count, only well-formed spans count, at most 40 of them,
    /// the newest kept, and a count needs its edge beside it.
    #[test]
    fn backfill_gaps_and_the_skip_count_are_read_with_absent_keys_as_none() {
        let gaps =
            |value: Value| backfill_gaps_of(&json!({ "state": "done", "backfill_gaps": value }));
        assert!(
            backfill_gaps_of(&json!({ "state": "done" })).is_empty(),
            "absent"
        );
        assert!(gaps(json!(null)).is_empty(), "null");
        assert!(gaps(json!("1-2")).is_empty(), "not an array");
        assert!(gaps(json!([])).is_empty(), "empty");
        assert_eq!(
            gaps(json!([
                { "from_ms": 10, "to_ms": 20 },
                { "from_ms": 30, "to_ms": 20 },
                { "from_ms": -1, "to_ms": 20 },
                { "from_ms": 1.5, "to_ms": 20 },
                { "from_ms": "10", "to_ms": 20 },
                { "from_ms": 10 },
                "a gap",
                { "from_ms": 40, "to_ms": 40, "mailbox": "ignored" },
            ])),
            vec![(10, 20), (40, 40)],
            "only whole spans with from <= to"
        );
        let many: Vec<Value> = (0..45u64)
            .map(|i| json!({ "from_ms": i, "to_ms": i + 1 }))
            .collect();
        let read = gaps(json!(many));
        assert_eq!(read.len(), MAX_BACKFILL_GAPS);
        assert_eq!(read.len(), 40);
        assert_eq!(read.first(), Some(&(5, 6)), "the oldest five dropped");
        assert_eq!(read.last(), Some(&(44, 45)), "newest last");

        let skip = |extra: Value| {
            let mut state = json!({ "state": "done" });
            for (key, value) in extra.as_object().expect("an object") {
                state[key] = value.clone();
            }
            seen_from_state(Some(&state)).backfill_skip
        };
        assert_eq!(skip(json!({})), None, "absent");
        assert_eq!(
            skip(json!({ "backfill_skip_count": 2, "backfill_skip_edge_ms": 500 })),
            Some((2, 500))
        );
        assert_eq!(skip(json!({ "backfill_skip_count": 1 })), None, "no edge");
        assert_eq!(
            skip(json!({ "backfill_skip_count": 0, "backfill_skip_edge_ms": 500 })),
            None,
            "a zero count is none"
        );
        assert_eq!(
            skip(json!({ "backfill_skip_count": 1, "backfill_skip_edge_ms": -5 })),
            None,
            "a negative edge"
        );
        assert_eq!(
            skip(json!({ "backfill_skip_count": "2", "backfill_skip_edge_ms": 500 })),
            None,
            "not a number"
        );
        let seen = seen_from_state(Some(&json!({
            "state": "done",
            "backfill_gaps": [{ "from_ms": 1, "to_ms": 2 }],
        })));
        assert_eq!(seen.backfill_gaps, vec![(1, 2)]);
        assert!(seen_from_state(None).backfill_gaps.is_empty());
    }

    /// int-gmrvvh#ac6: the crawl state says whether the backfill is pending
    /// the way the worker leaves it (dec-0s3jhm, asm-703mbm), and a pending
    /// one is held by the spacing alone where a complete one waits for the
    /// watermark, which `indexer.next.held_by` names.
    #[test]
    fn a_pending_backfill_is_read_from_the_crawl_state_and_never_waits_for_the_watermark() {
        let now: u64 = 400 * 86_400_000;
        let horizon = now - crate::index::MAIL_HORIZON_MS;
        let state = |extra: Value| {
            let mut state = json!({ "state": "done", "mail_completed_at": now - 60_000 });
            for (key, value) in extra.as_object().expect("an object") {
                state[key] = value.clone();
            }
            state
        };
        let rows: [(&str, Value, bool); 8] = [
            (
                "the worker says complete",
                state(json!({ "backfill_edge_ms": horizon, "backfill_complete": true })),
                true,
            ),
            (
                "an edge above the horizon, the flag false",
                state(
                    json!({ "backfill_edge_ms": now - 20 * 86_400_000_u64, "backfill_complete": false }),
                ),
                false,
            ),
            (
                "an edge above the horizon, no flag",
                state(json!({ "backfill_edge_ms": now - 20 * 86_400_000_u64 })),
                false,
            ),
            (
                "an older worker's state: a watermark and no edge key at all",
                state(json!({})),
                true,
            ),
            (
                "an edge at the horizon: nothing left to walk",
                state(json!({ "backfill_edge_ms": horizon - 60_000, "backfill_complete": false })),
                true,
            ),
            (
                "an edge that is not a number",
                state(json!({ "backfill_edge_ms": null })),
                false,
            ),
            (
                "no watermark: a first crawl, whatever the flag says",
                json!({ "state": "running", "backfill_complete": true }),
                false,
            ),
            (
                "no watermark and no keys: a first crawl",
                json!({ "state": "running" }),
                false,
            ),
        ];
        for (name, file, complete) in rows {
            let seen = seen_from_state(Some(&file));
            assert_eq!(seen.backfill_complete, complete, "{name}");
            assert_eq!(backfill_pending(&seen), !complete, "{name}");
            assert_eq!(
                seen.backfill_edge_ms,
                file.get("backfill_edge_ms").and_then(Value::as_u64),
                "{name}"
            );
        }
        assert!(backfill_pending(&seen_from_state(None)), "never crawled");
        assert!(backfill_pending(&Seen::unknown()), "unreadable");
        // The retry cap's keys (dec-pr2064) are read beside the cursor and
        // change nothing of it: a count mid-way is still a pending backfill.
        let counting = seen_from_state(Some(&state(json!({
            "backfill_edge_ms": now - 20 * 86_400_000_u64,
            "backfill_complete": false,
            "backfill_skip_count": 2,
            "backfill_skip_edge_ms": now - 20 * 86_400_000_u64,
        }))));
        assert!(backfill_pending(&counting));
        assert_eq!(counting.backfill_skip, Some((2, now - 20 * 86_400_000_u64)));

        // The gate: a watermark younger than the last word.
        let mut input = reading("done", Some(now - CRAWL_DUE_MS), Some(now - 5 * 60_000));
        input.now_ms = now;
        assert_eq!(
            crawl_due_at(&input),
            CrawlDue::At {
                at_ms: now - 5 * 60_000 + CRAWL_DUE_MS,
                gate: Gate::Watermark
            },
            "complete: the watermark holds"
        );
        input.backfill_pending = true;
        assert_eq!(crawl_due_at(&input), CrawlDue::Now, "pending: due now");
        input.updated_at_ms = Some(now - 60_000);
        assert_eq!(
            crawl_due_at(&input),
            CrawlDue::At {
                at_ms: now - 60_000 + CRAWL_DUE_MS,
                gate: Gate::Spacing
            },
            "pending: the spacing still holds"
        );
        assert_eq!(next_json(&input, now)["held_by"], "spacing");
    }

    const SECOND: u64 = 1_000;

    /// int-6e1r07#ac4: with no crawler alive, the gates say when a tick may
    /// start a crawl and which of them holds it longest. That moment is
    /// the next crawl `bite index status` reports, and `crawl_due` is only
    /// the question whether it has come, so the status and a tick cannot
    /// disagree.
    #[test]
    fn crawl_due_at_names_the_moment_and_the_gate_that_holds_longest() {
        let now = 100_000_000;
        let interval = CRAWL_DUE_MS;
        use CrawlDue::{At, Never, Now};
        let at = |at_ms, gate| At { at_ms, gate };

        // a state that cannot be read starts nothing, ever
        assert_eq!(crawl_due_at(&reading("unknown", None, None)), Never);
        // nothing ever crawled: now
        assert_eq!(crawl_due_at(&reading("never_run", None, None)), Now);
        // the spacing: one interval after the crawl state's last word
        assert_eq!(
            crawl_due_at(&reading("done", Some(now - 60 * SECOND), None)),
            at(now - 60 * SECOND + interval, Gate::Spacing)
        );
        // a stamp a little ahead of now (the clock stepped back) still holds
        assert_eq!(
            crawl_due_at(&reading("done", Some(now + 60 * SECOND), None)),
            at(now + 60 * SECOND + interval, Gate::Spacing)
        );
        // one further ahead than the longest backoff was a wrong clock, and
        // counts as nothing recorded
        assert_eq!(
            crawl_due_at(&reading("done", Some(now + 25 * 3_600_000), None)),
            Now
        );
        // the daemon's own last start
        let mut input = reading("done", Some(now - 30 * 60 * SECOND), None);
        input.last_spawn_ms = Some(now - 100 * SECOND);
        assert_eq!(
            crawl_due_at(&input),
            at(now - 100 * SECOND + interval, Gate::OwnStart)
        );
        // both hold: the later moment, and its gate
        input.updated_at_ms = Some(now - 800 * SECOND);
        assert_eq!(
            crawl_due_at(&input),
            at(now - 100 * SECOND + interval, Gate::OwnStart)
        );
        input.last_spawn_ms = Some(now - 890 * SECOND);
        assert_eq!(
            crawl_due_at(&input),
            at(now - 800 * SECOND + interval, Gate::Spacing)
        );

        // the backoff: after five failures each further one doubles the interval
        let mut failing = reading("done", Some(now - 1_000 * SECOND), None);
        failing.failures = 6;
        assert_eq!(
            crawl_due_at(&failing),
            at(now - 1_000 * SECOND + 2 * interval, Gate::Backoff)
        );
        // a cancel is never held for it
        failing.crawl_state = "cancelled";
        assert_eq!(crawl_due_at(&failing), Now);
        // nothing to count the backoff from: one try, which the spacing bounds
        let mut bulk = reading("done", Some(now - 1_000 * SECOND), None);
        bulk.failures = 6;
        bulk.bulk_job = true;
        assert_eq!(crawl_due_at(&bulk), Now);

        // the watermark: one interval after the last completed crawl
        assert_eq!(
            crawl_due_at(&reading(
                "done",
                Some(now - 1_000 * SECOND),
                Some(now - 60 * SECOND)
            )),
            at(now - 60 * SECOND + interval, Gate::Watermark)
        );
        // a watermark further ahead than one interval was a wrong clock
        assert_eq!(
            crawl_due_at(&reading(
                "done",
                Some(now - 1_000 * SECOND),
                Some(now + 2 * interval)
            )),
            Now
        );
        // a failing crawl is held by its backoff and nothing after it: the
        // watermark is for crawls that are not failing, as `decide` always
        // had it, so a fresh one neither adds a hold nor lifts the backoff
        failing.crawl_state = "failed";
        failing.last_completed_ms = Some(now - 60 * SECOND);
        assert_eq!(
            crawl_due_at(&failing),
            at(now - 1_000 * SECOND + 2 * interval, Gate::Backoff)
        );
        failing.updated_at_ms = Some(now - 3_000 * SECOND);
        assert_eq!(
            crawl_due_at(&failing),
            Now,
            "past the backoff a failing crawl starts, a fresh watermark or not"
        );
        failing.updated_at_ms = Some(now - 1_000 * SECOND);
        failing.last_completed_ms = Some(now - 1_000 * SECOND);
        assert_eq!(
            crawl_due_at(&failing),
            at(now - 1_000 * SECOND + 2 * interval, Gate::Backoff)
        );
        // a crawl that finished once: the spacing and the watermark let go
        // together, and the spacing is the one named
        let once = reading("done", Some(now - 60 * SECOND), Some(now - 60 * SECOND));
        assert_eq!(
            crawl_due_at(&once),
            at(now - 60 * SECOND + interval, Gate::Spacing)
        );

        // `crawl_due` is the question whether that moment has come
        for input in [
            reading("unknown", None, None),
            reading("never_run", None, None),
            reading("done", Some(now - 60 * SECOND), None),
            reading("done", Some(now - 30 * 60 * SECOND), None),
        ] {
            assert_eq!(crawl_due(&input), crawl_due_at(&input) == Now, "{input:?}");
        }
    }

    /// int-02pcn1#ac1: a first try is one no heartbeat records a crawl start
    /// for: none, one that cannot be read, or one whose `crawl_started_ms`
    /// is null. On it the crawl state's own counter is left out of the
    /// count the gates read, and what only the daemon heard of stays in.
    #[test]
    fn a_first_try_is_one_no_heartbeat_records_a_start_for() {
        assert!(first_try(None), "no heartbeat");
        let mut started = beat(Action::None, json!({}));
        started.crawl_started_ms = None;
        assert!(first_try(Some(&started)), "a heartbeat with no start");
        started.crawl_started_ms = Some(4_000);
        assert!(!first_try(Some(&started)), "a start is recorded");
        // A heartbeat that cannot be read counts as none, as
        // `read_heartbeat` gives it: neither half-written JSON nor a link.
        let dir = tempfile::tempdir().expect("temp dir");
        let torn = dir.path().join("indexer-state.json");
        std::fs::write(&torn, br#"{"last_tick_ms":9,"crawl_started_ms":4"#).expect("torn");
        assert!(first_try(read_heartbeat(&torn).as_ref()), "torn");
        let real = dir.path().join("real.json");
        write_heartbeat_to(&real, &started).expect("a heartbeat");
        assert!(!first_try(read_heartbeat(&real).as_ref()), "readable");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        assert!(
            first_try(read_heartbeat(&link).as_ref()),
            "a link is not read"
        );

        // the count the gates read
        assert_eq!(failures_for_gating(34, 0, true), 0);
        assert_eq!(
            failures_for_gating(34, 2, true),
            2,
            "silent and installs stay"
        );
        assert_eq!(failures_for_gating(34, 0, false), 34);
        assert_eq!(failures_for_gating(34, 2, false), 36);
        assert_eq!(failures_for_gating(u64::MAX, 2, false), u64::MAX);
    }

    /// int-02pcn1#ac1, int-02pcn1#ac2: the gates, the daemon's state and its
    /// next crawl read the same count. On a first try 34 failures (and 5)
    /// left by an older bite hold nothing: idle, the crawl due once the
    /// spacing lets it. After a start the ladder holds as before: backoff,
    /// 34 failures a day from the last one. A block, a dead crawl waiting
    /// for Mail and a cancel keep their own rules either way.
    #[test]
    fn a_first_try_is_not_held_by_failures_an_older_bite_left() {
        let now = 100_000_000;
        let hour = 3_600_000;
        use CrawlDue::{At, Now};
        use DaemonState::{Backoff, Blocked, Idle};
        let gated = |seen: u64, first: bool| {
            let mut input = reading("failed", Some(now - hour), None);
            input.failures = failures_for_gating(seen, 0, first);
            input
        };
        for seen in [34, 5] {
            let first = gated(seen, true);
            assert_eq!(crawl_due_at(&first), Now, "{seen}");
            assert!(decide(&first).spawn, "{seen}");
            assert_eq!(daemon_state(&first, false), Idle, "{seen}");
            assert_eq!(
                next_json(&first, now),
                json!({ "action": "crawl", "at_ms": now, "in_ms": 0, "held_by": null }),
                "{seen}"
            );
            // the spacing still holds a first try
            let mut fresh = first;
            fresh.updated_at_ms = Some(now - 60 * SECOND);
            assert_eq!(
                crawl_due_at(&fresh),
                At {
                    at_ms: now - 60 * SECOND + CRAWL_DUE_MS,
                    gate: Gate::Spacing
                },
                "{seen}"
            );
            assert!(!decide(&fresh).spawn, "{seen}");
        }
        // after a start: the ladder, as before
        let after = gated(34, false);
        assert_eq!(daemon_state(&after, false), Backoff);
        assert_eq!(
            crawl_due_at(&after),
            At {
                at_ms: now - hour + 24 * hour,
                gate: Gate::Backoff
            }
        );
        assert!(!decide(&after).spawn);
        assert_eq!(next_json(&after, now)["held_by"], "backoff");
        let five = gated(5, false);
        assert_eq!(daemon_state(&five, false), Backoff, "five is the bound");

        // their own rules, first try or not
        for first in [true, false] {
            for (state, want) in [
                ("blocked", Blocked),
                ("waiting_mail", Blocked),
                ("cancelled", Idle),
            ] {
                let mut input = reading(state, Some(now - 30 * 60 * SECOND), None);
                input.failures = failures_for_gating(34, 0, first);
                assert_eq!(
                    daemon_state(&input, false),
                    want,
                    "{state}, first try {first}"
                );
            }
        }
    }

    /// int-6e1r07#ac4: the state a daemon is in and what it does next come
    /// from the reading its next tick would make, so they agree with it.
    #[test]
    fn indexer_state_and_next_come_from_the_reading_a_tick_makes() {
        let now = 100_000_000;
        use DaemonState::{Backoff, Blocked, Idle, Running};

        // a live crawl is watched, whatever the file says
        let mut input = reading("unknown", None, None);
        input.crawler_alive = true;
        assert_eq!(daemon_state(&input, false), Running);
        assert_eq!(next_json(&input, now)["action"], "watch");

        // idle, with a crawl due now
        let input = reading("never_run", None, None);
        assert_eq!(daemon_state(&input, false), Idle);
        assert_eq!(
            next_json(&input, now),
            json!({ "action": "crawl", "at_ms": now, "in_ms": 0, "held_by": null })
        );
        // idle, held by the spacing
        let input = reading("done", Some(now - 60 * SECOND), None);
        assert_eq!(daemon_state(&input, false), Idle);
        assert_eq!(
            next_json(&input, now),
            json!({
                "action": "crawl",
                "at_ms": now - 60 * SECOND + CRAWL_DUE_MS,
                "in_ms": CRAWL_DUE_MS - 60 * SECOND,
                "held_by": "spacing",
            })
        );

        // blocked: a person is needed, and nothing is scheduled
        for state in ["unknown", "blocked", "waiting_mail"] {
            let input = reading(state, Some(now - 30 * 60 * SECOND), None);
            assert_eq!(daemon_state(&input, false), Blocked, "{state}");
        }
        assert_eq!(
            next_json(&reading("unknown", None, None), now),
            nothing_scheduled()
        );
        // ... while a dead crawl left waiting for Mail is tried again when
        // the spacing lets it: blocked, and still a crawl ahead
        let waiting = reading("waiting_mail", Some(now - 30 * 60 * SECOND), None);
        assert_eq!(next_json(&waiting, now)["action"], "crawl");
        // ... and the last tick failing is a block too
        let input = reading("done", Some(now - 60 * SECOND), None);
        assert_eq!(daemon_state(&input, true), Blocked);
        // a live crawl outranks a failed tick: it is what is happening
        let mut input = reading("done", Some(now - 60 * SECOND), None);
        input.crawler_alive = true;
        assert_eq!(daemon_state(&input, true), Running);

        // backoff: five failures or more, until one ends well; never for a cancel
        let mut failing = reading("failed", Some(now - 1_000 * SECOND), None);
        failing.failures = MAX_EAGER_FAILURES;
        assert_eq!(daemon_state(&failing, false), Backoff);
        // at five the wait is one interval, which has passed: due now
        assert_eq!(next_json(&failing, now)["held_by"], Value::Null);
        failing.failures = MAX_EAGER_FAILURES + 1;
        assert_eq!(next_json(&failing, now)["held_by"], "backoff");
        failing.failures = MAX_EAGER_FAILURES - 1;
        assert_eq!(daemon_state(&failing, false), Idle);
        failing.failures = MAX_EAGER_FAILURES;
        failing.crawl_state = "cancelled";
        assert_eq!(daemon_state(&failing, false), Idle);
        // blocked comes first: a person is needed whatever else is true
        let mut blocked = reading("waiting_mail", Some(now - 30 * 60 * SECOND), None);
        blocked.failures = 9;
        assert_eq!(daemon_state(&blocked, false), Blocked);

        for (state, word) in [
            (Idle, "idle"),
            (Running, "running"),
            (Blocked, "blocked"),
            (Backoff, "backoff"),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), word);
        }
        for (gate, word) in [
            (Gate::Spacing, "spacing"),
            (Gate::OwnStart, "own_start"),
            (Gate::Backoff, "backoff"),
            (Gate::Watermark, "watermark"),
        ] {
            assert_eq!(serde_json::to_value(gate).unwrap(), word);
        }
    }

    /// int-s3zjz1#ac3 (dec-5012a0): the re-probe cadence of a blocked crawl,
    /// one row per reason. Mail closed is probed every 2 minutes, a missing
    /// permission every 5, and any other reason, or none, at the crawl
    /// interval.
    #[test]
    fn blocked_hold_ms_is_pinned_per_reason() {
        for (reason, minutes) in [
            (Some("mail_not_running"), 2),
            (Some("needs_permission"), 5),
            (Some("mail_unresponsive"), 15),
            (Some("full_disk_access"), 15),
            (Some("a_word_from_a_newer_worker"), 15),
            (Some(""), 15),
            (None, 15),
        ] {
            assert_eq!(blocked_hold_ms(reason), minutes * 60_000, "{reason:?}");
        }
        assert_eq!(MAIL_NOT_RUNNING_HOLD_MS, 2 * 60_000);
        assert_eq!(NEEDS_PERMISSION_HOLD_MS, 5 * 60_000);
        assert_eq!(BLOCKED_HOLD_MS, CRAWL_DUE_MS);
    }

    /// One reading of a `blocked` crawl state written `ago_ms` before now,
    /// for `reason`.
    fn blocked<'a>(reason: Option<&'a str>, ago_ms: u64) -> TickInput<'a> {
        let mut input = reading("blocked", Some(100_000_000 - ago_ms), None);
        input.blocked_reason = reason;
        input
    }

    /// int-s3zjz1#ac3: a blocked crawl waits for a person. Its next probe is
    /// held by the hold of its reason, from the state's last word and from
    /// the daemon's own start; never by the failure backoff (a block is not
    /// a failure) nor by the watermark (it is waiting, not fresh). An access
    /// granted after the block lifts it at once, and the tick after that
    /// starts a normal crawl.
    #[test]
    fn a_blocked_crawl_is_held_by_its_reason_and_lifted_by_a_grant() {
        let now = 100_000_000;
        use CrawlDue::{At, Now};
        let at = |at_ms, gate| At { at_ms, gate };

        // per reason: the spacing after the state's last word
        for (reason, hold) in [
            (Some("mail_not_running"), 2 * 60 * SECOND),
            (Some("needs_permission"), 5 * 60 * SECOND),
            (Some("something_new"), CRAWL_DUE_MS),
            (None, CRAWL_DUE_MS),
        ] {
            let input = blocked(reason, 60 * SECOND);
            assert_eq!(
                crawl_due_at(&input),
                at(now - 60 * SECOND + hold, Gate::Spacing),
                "{reason:?}"
            );
            assert!(!decide(&input).spawn, "{reason:?}: inside the hold");
            // the first tick after the hold starts the probe
            let input = blocked(reason, hold);
            assert_eq!(crawl_due_at(&input), Now, "{reason:?}");
            assert!(decide(&input).spawn, "{reason:?}: the hold has passed");
            let input = blocked(reason, hold - 1);
            assert!(!decide(&input).spawn, "{reason:?}: a millisecond short");
            // the daemon's own start is held as long, and no longer
            let mut input = blocked(reason, 60 * 60 * SECOND);
            input.last_spawn_ms = Some(now - 30 * SECOND);
            assert_eq!(
                crawl_due_at(&input),
                at(now - 30 * SECOND + hold, Gate::OwnStart),
                "{reason:?}"
            );
            input.last_spawn_ms = Some(now - hold);
            assert_eq!(crawl_due_at(&input), Now, "{reason:?}");
        }

        // no failure backoff, however many failures the state carries: the
        // worker leaves `failures` as it was, and a block is not one
        let mut many = blocked(Some("needs_permission"), 5 * 60 * SECOND);
        many.failures = 9;
        assert_eq!(crawl_due_at(&many), Now);
        assert!(decide(&many).spawn);
        let mut failing = many;
        failing.crawl_state = "failed";
        failing.blocked_reason = None;
        assert!(
            matches!(
                crawl_due_at(&failing),
                At {
                    gate: Gate::Backoff,
                    ..
                }
            ),
            "the same reading, failed, is in backoff"
        );
        // ... and the state still reads blocked, not backoff
        assert_eq!(daemon_state(&many, false), DaemonState::Blocked);

        // no watermark gate: a fresh watermark does not hold a probe
        let mut fresh = blocked(Some("mail_not_running"), 2 * 60 * SECOND);
        fresh.last_completed_ms = Some(now - 60 * SECOND);
        assert_eq!(crawl_due_at(&fresh), Now);
        let mut done = fresh;
        done.crawl_state = "done";
        done.blocked_reason = None;
        done.updated_at_ms = Some(now - 30 * 60 * SECOND);
        assert!(
            matches!(
                crawl_due_at(&done),
                At {
                    gate: Gate::Watermark,
                    ..
                }
            ),
            "the same watermark holds a done crawl"
        );

        // `indexer.next` reports the hold, and the state is blocked
        let input = blocked(Some("needs_permission"), 60 * SECOND);
        assert_eq!(daemon_state(&input, false), DaemonState::Blocked);
        assert_eq!(
            next_json(&input, now),
            json!({
                "action": "crawl",
                "at_ms": now + 4 * 60 * SECOND,
                "in_ms": 4 * 60 * SECOND,
                "held_by": "spacing",
            })
        );

        // a probe that found access granted after the block lifts it: due
        // now, and the first tick after it spawns
        let mut granted = blocked(Some("needs_permission"), 60 * SECOND);
        granted.access_granted_ms = Some(now - 10 * SECOND);
        assert_eq!(crawl_due_at(&granted), Now);
        assert!(decide(&granted).spawn);
        assert_eq!(next_json(&granted, now)["held_by"], Value::Null);
        // ... and the daemon reads idle, not blocked, while the next tick
        // is about to crawl
        assert_eq!(daemon_state(&granted, false), DaemonState::Idle);
        // a tick that failed still reads blocked
        assert_eq!(daemon_state(&granted, true), DaemonState::Blocked);
        // ... at the very moment of the block's last word too
        granted.access_granted_ms = Some(now - 60 * SECOND);
        assert_eq!(crawl_due_at(&granted), Now);
        // ... and over the daemon's own start before the grant
        granted.last_spawn_ms = Some(now - 61 * SECOND);
        assert_eq!(crawl_due_at(&granted), Now);
        // a stamp older than the block does not: the block came after it
        granted.last_spawn_ms = None;
        granted.access_granted_ms = Some(now - 61 * SECOND);
        assert_eq!(
            crawl_due_at(&granted),
            at(now + 4 * 60 * SECOND, Gate::Spacing)
        );
        assert!(!decide(&granted).spawn);
        // a stamp from a clock more than an interval ahead counts as nothing
        granted.access_granted_ms = Some(now + CRAWL_DUE_MS + 1);
        assert_eq!(
            crawl_due_at(&granted),
            at(now + 4 * 60 * SECOND, Gate::Spacing)
        );
        // ... and so does one only a little ahead (the clock stepped back
        // since it was written): it would lift the block on every tick, as
        // no start could come after it, so it lifts nothing
        for ahead in [1, 60 * SECOND, CRAWL_DUE_MS] {
            granted.access_granted_ms = Some(now + ahead);
            assert_eq!(
                crawl_due_at(&granted),
                at(now + 4 * 60 * SECOND, Gate::Spacing),
                "{ahead} ms ahead"
            );
            assert!(!decide(&granted).spawn, "{ahead} ms ahead");
            assert_eq!(daemon_state(&granted, false), DaemonState::Blocked);
        }
        // exactly now still lifts it
        granted.access_granted_ms = Some(now);
        assert_eq!(crawl_due_at(&granted), Now);
        // a start after the grant has spent it: that crawl died before
        // writing, and the next one waits like any other block
        granted.access_granted_ms = Some(now - 10 * SECOND);
        granted.last_spawn_ms = Some(now - 5 * SECOND);
        assert_eq!(
            crawl_due_at(&granted),
            at(now - 5 * SECOND + 5 * 60 * SECOND, Gate::OwnStart)
        );
        // a block with no last word at all is lifted by any grant
        let mut bare = reading("blocked", None, None);
        bare.access_granted_ms = Some(now - 10 * SECOND);
        bare.last_spawn_ms = Some(now - 20 * SECOND);
        assert_eq!(crawl_due_at(&bare), Now);
        // a grant changes nothing for a state that is not blocked
        let mut not_blocked = reading("done", Some(now - 60 * SECOND), None);
        not_blocked.access_granted_ms = Some(now - 10 * SECOND);
        assert_eq!(
            crawl_due_at(&not_blocked),
            at(now - 60 * SECOND + CRAWL_DUE_MS, Gate::Spacing)
        );
        // a live crawler is watched, blocked or not
        let mut alive = blocked(Some("mail_not_running"), 60 * 60 * SECOND);
        alive.crawler_alive = true;
        assert!(!decide(&alive).spawn);
    }

    /// int-s3zjz1#ac3 (dec-39q2g1): the crawl state's `reason` and `probe`
    /// are read only for a `blocked` state, and only as tokens.
    #[test]
    fn a_blocked_state_carries_its_reason_and_probe_only_as_tokens() {
        let seen = seen_from_state(Some(&json!({
            "state": "blocked", "reason": "needs_permission",
            "probe": "mail_automation:-1743", "failures": 3,
        })));
        assert_eq!(seen.state, "blocked");
        assert_eq!(seen.reason.as_deref(), Some("needs_permission"));
        assert_eq!(seen.probe.as_deref(), Some("mail_automation:-1743"));
        assert_eq!(seen.failures, 3, "a block leaves the counter as it was");
        assert!(seen.terminal, "the worker that wrote it has ended");
        // not a token: read as nothing
        let seen = seen_from_state(Some(&json!({
            "state": "blocked", "reason": "Needs Permission /Users/me", "probe": 7,
        })));
        assert_eq!(seen.reason, None);
        assert_eq!(seen.probe, None);
        // any other state carries neither, whatever the file holds
        let seen = seen_from_state(Some(&json!({
            "state": "failed", "reason": "needs_permission", "probe": "mail_accounts:-600",
        })));
        assert_eq!(seen.reason, None);
        assert_eq!(seen.probe, None);
        assert_eq!(seen_from_state(None).reason, None);

        for (probe, ok) in [
            ("mail_automation:-1743", true),
            ("mail_accounts:-600", true),
            ("mail_accounts:0", true),
            ("mail_accounts:none", true),
            ("mail_accounts:999999", true),
            ("mail_accounts:-999999", true),
            ("mail_accounts:1234567", false),
            ("mail_accounts:-", false),
            ("mail_accounts:", false),
            ("mail_accounts:-none", false),
            ("mail_accounts:12a", false),
            ("mail_accounts", false),
            (":-1743", false),
            ("Mail:-1743", false),
            ("mail:-1743:x", false),
            (&format!("{}:1", "a".repeat(33)), false),
            (&format!("{}:1", "a".repeat(32)), true),
        ] {
            assert_eq!(is_probe_token(probe), ok, "{probe}");
        }
    }

    /// int-s3zjz1#ac3: the probe stamp is written private and read back
    /// only from a plain file of a sane size, never through a link.
    #[test]
    fn the_access_granted_stamp_round_trips_and_is_read_only_from_a_plain_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("access-granted");
        assert_eq!(read_access_granted(&path), None, "no stamp yet");
        write_access_granted_to(&path, 1_800_000_000_123).unwrap();
        assert_eq!(read_access_granted(&path), Some(1_800_000_000_123));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // through a link: not read
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read_access_granted(&link), None);
        // not what a probe writes: nothing
        std::fs::write(&path, b"{\"at_ms\":\"soon\"}").unwrap();
        assert_eq!(read_access_granted(&path), None);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(read_access_granted(&path), None);
        assert_eq!(access_granted_path().file_name().unwrap(), "access-granted");
    }

    /// int-s3zjz1#ac4: neither the daemon nor the status and lazy path can
    /// show a permission dialog. Their non-test text names no call that
    /// can, and no argument that asks for one; the crawls they start pass
    /// no arguments at all. The banned words are built from pieces so this
    /// test, which lies past the cut, is the only place they appear whole.
    #[test]
    fn neither_the_daemon_nor_the_lazy_path_can_raise_a_permission_dialog() {
        let banned = [
            ["ask", "UserIfNeeded"].concat(),
            ["request", "Access"].concat(),
            ["osa", "script"].concat(),
            ["AEDetermine", "Permission"].concat(),
            ["-", "-ask"].concat(),
        ];
        for (name, src) in [
            ("daemon.rs", include_str!("daemon.rs")),
            ("index.rs", include_str!("index.rs")),
        ] {
            let prod = &src[..src.find("\n#[cfg(test)]").expect("test module marker")];
            assert!(prod.len() > 10_000, "{name}: the cut is off-target");
            for word in &banned {
                assert!(
                    !prod.contains(word.as_str()),
                    "{name} must not name `{word}` outside its tests"
                );
            }
        }
        // the crawls the daemon's tick and the lazy path start take no
        // arguments of theirs
        let daemon = include_str!("daemon.rs");
        let index = include_str!("index.rs");
        let body = |src: &'static str, marker: &str| {
            let start = src.find(marker).expect("tripwire anchor lost");
            let rest = &src[start..];
            &rest[..rest.find("\n}\n").expect("end of the function")]
        };
        for (name, slice) in [
            ("tick", body(daemon, "\nfn tick() -> Tick {")),
            (
                "auto_refresh_if_stale",
                body(index, "\nfn auto_refresh_if_stale() {"),
            ),
        ] {
            assert!(
                slice.contains("spawn_crawl(&json!({}))"),
                "{name} starts a crawl with no arguments"
            );
        }
    }

    /// int-gmrvvh#ac5: no failure stops the indexer for good. A crawl state
    /// that cannot be read is moved aside once it has been unreadable for a
    /// whole interval and nothing has written it for as long, so a worker
    /// mid-write never loses its file and nobody has to move it by hand
    /// (dec-bj7vt1).
    #[test]
    fn an_unreadable_crawl_state_is_moved_aside_after_one_interval() {
        use UnreadableAction::{MoveAside, Wait};
        let now = 1_800_000_000_000;
        let i = CRAWL_DUE_MS;
        let cases = [
            ("young file, just seen", now, Some(now - 1_000), Wait),
            (
                "young file, seen long ago",
                now - 2 * i,
                Some(now - 60_000),
                Wait,
            ),
            ("old file, just seen", now, Some(now - 2 * i), Wait),
            (
                "old file, seen an interval ago",
                now - i,
                Some(now - i),
                MoveAside,
            ),
            (
                "old file, seen long ago",
                now - 3 * i,
                Some(now - 5 * i),
                MoveAside,
            ),
            (
                "mtime a little ahead of the clock",
                now - 2 * i,
                Some(now + 60_000),
                Wait,
            ),
            (
                "mtime far ahead of the clock",
                now - 2 * i,
                Some(now + 2 * i),
                MoveAside,
            ),
            ("mtime far ahead, just seen", now, Some(now + 2 * i), Wait),
            ("no mtime, seen an interval ago", now - i, None, MoveAside),
            ("no mtime, just seen", now - 1_000, None, Wait),
            (
                "first sighting ahead of the clock",
                now + 60_000,
                Some(now - 2 * i),
                Wait,
            ),
        ];
        for (what, first_seen, mtime, expected) in cases {
            assert_eq!(
                unreadable_action(first_seen, mtime, now),
                expected,
                "{what}"
            );
        }
    }

    /// int-gmrvvh#ac5: the move keeps the newest three crawl states moved
    /// aside and deletes only older files of that name.
    #[test]
    fn only_the_newest_three_unreadable_crawl_states_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        for ms in [10, 40, 20, 30, 50] {
            std::fs::write(data.join(format!("{UNREADABLE_PREFIX}{ms}")), b"x").unwrap();
        }
        std::fs::write(data.join("crawl-state.json.unreadable-old"), b"x").unwrap();
        std::fs::write(data.join("index.lance.corrupt-1"), b"x").unwrap();
        prune_unreadable(data);
        let mut left: Vec<String> = std::fs::read_dir(data)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "crawl-state.json.unreadable-30",
                "crawl-state.json.unreadable-40",
                "crawl-state.json.unreadable-50",
                "crawl-state.json.unreadable-old",
                "index.lance.corrupt-1",
            ]
        );
    }

    /// A heartbeat from before `unreadable_since_ms` reads with none, and a
    /// heartbeat with none leaves the key out.
    #[test]
    fn the_first_sighting_of_an_unreadable_crawl_state_rides_the_heartbeat() {
        let old: Heartbeat = serde_json::from_value(json!({
            "last_tick_ms": 1, "action": "none", "pid": 2, "version": "0.5.0",
            "crawl_started_ms": null,
        }))
        .unwrap();
        assert_eq!(old.unreadable_since_ms, None);
        assert!(!serde_json::to_string(&old)
            .unwrap()
            .contains("unreadable_since_ms"));
        let seen = Heartbeat {
            unreadable_since_ms: Some(7),
            ..old
        };
        let back: Heartbeat = serde_json::from_str(&serde_json::to_string(&seen).unwrap()).unwrap();
        assert_eq!(back.unreadable_since_ms, Some(7));
    }

    /// A state file that is a link, a directory or far larger than bite
    /// writes it is not read.
    #[test]
    fn a_state_file_must_be_a_plain_file_of_a_sane_size() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.json");
        std::fs::write(&plain, b"{}").unwrap();
        assert_eq!(read_state_file(&plain).unwrap(), b"{}");
        assert_eq!(
            read_state_file(&dir.path().join("missing.json"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&plain, &link).unwrap();
        assert_eq!(
            read_state_file(&link).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(
            read_state_file(dir.path()).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; STATE_FILE_MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(
            read_state_file(&big).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        // so a heartbeat that is a link reads as none
        let whole = serde_json::to_vec(&beat(Action::None, serde_json::Value::Null)).unwrap();
        std::fs::write(&plain, whole).unwrap();
        assert!(read_heartbeat(&plain).is_some());
        assert!(read_heartbeat(&link).is_none());
    }

    /// int-6e1r07#ac4 (dec-q12mp5): the heartbeat says whether launchd
    /// started the daemon. launchd is the parent, or named the process as
    /// the agent's service; a name inherited from the app that started a
    /// terminal is not that.
    #[test]
    fn only_launchd_as_parent_or_as_the_service_name_started_the_daemon() {
        use std::ffi::OsStr;
        let label = OsStr::new(crate::login_item::LABEL);
        assert!(started_by_launchd_from(1, None));
        assert!(started_by_launchd_from(36719, Some(label)));
        assert!(!started_by_launchd_from(
            36719,
            Some(OsStr::new("com.apple.Terminal"))
        ));
        assert!(!started_by_launchd_from(
            36719,
            Some(OsStr::new("application.com.t3tools.t3code.1.2"))
        ));
        assert!(!started_by_launchd_from(36719, Some(OsStr::new(""))));
        assert!(!started_by_launchd_from(36719, None));
        // the field is written with the heartbeat and read back
        let mut beat = beat(Action::None, serde_json::Value::Null);
        beat.by_launchd = None;
        assert_eq!(beat.by_launchd, None);
        beat.by_launchd = Some(true);
        let text = serde_json::to_string(&beat).unwrap();
        assert!(text.ends_with(",\"by_launchd\":true}"), "{text}");
        assert_eq!(
            serde_json::from_str::<Heartbeat>(&text).unwrap().by_launchd,
            Some(true)
        );
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        const MIN_MS: u64 = 60_000;
        for (failures, want) in [
            (0, 15 * MIN_MS),
            (4, 15 * MIN_MS),
            (5, 15 * MIN_MS),
            (6, 30 * MIN_MS),
            (7, 60 * MIN_MS),
            (8, 2 * 3_600_000),
            (10, 8 * 3_600_000),
            (12, DAY_MS),
            (40, DAY_MS),
        ] {
            assert_eq!(backoff_ms(failures, DAY_MS), want, "failures {failures}");
        }
        // A cap under the first step wins at once; no cap means no wait.
        assert_eq!(backoff_ms(9, 10 * MIN_MS), 10 * MIN_MS);
        assert_eq!(backoff_ms(5, 0), 0);
    }

    fn beat(action: Action, detail: serde_json::Value) -> Heartbeat {
        Heartbeat {
            last_tick_ms: 5_000,
            action,
            pid: 4242,
            version: "0.0.0-test".to_string(),
            crawl_started_ms: Some(4_000),
            silent_failures: 0,
            detail,
            by_launchd: Some(false),
            install_failures: 0,
            install_last_ms: None,
            unreadable_since_ms: None,
        }
    }

    /// The heartbeat's one word for what a tick did, the heaviest first,
    /// and what each prints as.
    #[test]
    fn action_names_the_heaviest_thing_a_tick_did() {
        for (started, batches, alive, want) in [
            (true, 0, false, Action::Spawned),
            (true, 3, false, Action::Spawned),
            (false, 3, false, Action::Ingested),
            (false, 3, true, Action::Ingested),
            (false, 0, true, Action::Waited),
            (false, 0, false, Action::None),
        ] {
            assert_eq!(action_of(started, batches, alive), want);
        }
        for (action, text) in [
            (Action::Spawned, "spawned"),
            (Action::Ingested, "ingested"),
            (Action::Waited, "waited"),
            (Action::None, "none"),
        ] {
            assert_eq!(serde_json::to_value(action).unwrap(), text);
        }
    }

    /// int-ahed10#ac4: a tick's heartbeat is a file with the tick's time
    /// and action, and `bite index status` shows it under `indexer`. This
    /// pins the file itself: written whole and private, read back as
    /// written, a failed write leaving what was there and no temporary.
    /// That a tick writes it where `heartbeat_path` says is pinned end to
    /// end in tests/daemon.rs.
    #[test]
    fn heartbeat_is_replaced_whole_and_private() {
        let dir = tempfile::Builder::new()
            .prefix("bite-test-heartbeat-")
            .tempdir()
            .unwrap();
        let path = dir.path().join("indexer-state.json");
        assert!(read_heartbeat(&path).is_none(), "nothing yet");

        let first = beat(Action::Spawned, serde_json::json!({ "crawl_pid": 7 }));
        write_heartbeat_to(&path, &first).unwrap();
        let second = beat(
            Action::Ingested,
            serde_json::json!({ "batches_ingested": 2, "rows": 6 }),
        );
        write_heartbeat_to(&path, &second).unwrap();

        assert_eq!(read_heartbeat(&path).as_ref(), Some(&second));
        assert_eq!(second.crawl_started_ms, Some(4_000));
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let names = |dir: &std::path::Path| -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            names(dir.path()),
            ["indexer-state.json"],
            "no temporary left behind"
        );

        // A write that cannot finish leaves what was there, and nothing else.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_heartbeat_to(&blocked, &first).is_err());
        assert!(blocked.is_dir());
        assert_eq!(names(dir.path()), ["blocked", "indexer-state.json"]);

        // A heartbeat from a newer daemon, with an action this build does
        // not know and no detail, still reads: the rest is shown as written.
        std::fs::write(
            &path,
            br#"{"last_tick_ms":9,"action":"teleported","pid":1,"version":"9.0.0","crawl_started_ms":null}"#,
        )
        .unwrap();
        let newer = read_heartbeat(&path).expect("an unknown action is not an unreadable file");
        assert_eq!(newer.action, Action::Other);
        assert_eq!(newer.version, "9.0.0");
        assert!(newer.detail.is_null());
        assert_eq!(indexer_json(&newer, false, 9)["action"], "other");

        std::fs::write(&path, b"{not json").unwrap();
        assert!(
            read_heartbeat(&path).is_none(),
            "an unreadable file is no heartbeat"
        );
    }

    /// A daemon inherits a crawl-start stamp from the heartbeat it found,
    /// unless the clock has left that stamp behind.
    #[test]
    fn an_inherited_start_the_clock_left_behind_is_dropped() {
        let mut b = beat(Action::None, serde_json::Value::Null);
        b.crawl_started_ms = Some(2 * CRAWL_DUE_MS);
        assert_eq!(
            trusted_crawl_started(&b, 3 * CRAWL_DUE_MS),
            Some(2 * CRAWL_DUE_MS)
        );
        // exactly one interval ahead: kept, the clock may have stepped, and
        // read as now so it holds one interval from here (dec-1gx129)
        assert_eq!(trusted_crawl_started(&b, CRAWL_DUE_MS), Some(CRAWL_DUE_MS));
        // further: written by a clock that was ahead
        assert_eq!(trusted_crawl_started(&b, CRAWL_DUE_MS - 1), None);
        b.crawl_started_ms = None;
        assert_eq!(trusted_crawl_started(&b, 3 * CRAWL_DUE_MS), None);
    }

    /// A fake wall clock for `sleep_until`: each sleep advances it by what
    /// was asked, plus a jump after a given slice. Returns the outcome and
    /// the sleeps asked for, counted, never timed.
    fn sleep_on_a_fake_clock(
        start_ms: u64,
        deadline_ms: u64,
        max_slices: u64,
        jump: Option<(usize, i64)>,
        stop_after: Option<usize>,
    ) -> (WaitOutcome, Vec<u64>) {
        let clock = std::cell::Cell::new(start_ms);
        let asked = std::cell::RefCell::new(Vec::new());
        let out = sleep_until(
            deadline_ms,
            &|| clock.get(),
            &mut |ms| {
                asked.borrow_mut().push(ms);
                let mut at = clock.get() + ms;
                if let Some((slice, by)) = jump {
                    if asked.borrow().len() == slice {
                        at = at.saturating_add_signed(by);
                    }
                }
                clock.set(at);
            },
            &|| stop_after.is_some_and(|after| asked.borrow().len() >= after),
            max_slices,
        );
        (out, asked.into_inner())
    }

    /// int-gmrvvh#ac2: ticks are scheduled by wall-clock time, so after a
    /// wake from sleep the next tick runs within one interval (here: at the
    /// end of the slice the wake landed in), and a clock stepped back never
    /// makes the wait longer than one interval of slices. A stop ends it
    /// within one slice; a tick that overran its interval does not sleep.
    #[test]
    fn the_next_tick_keeps_to_the_wall_clock() {
        let start = 1_000_000;
        let interval = 1_000;
        let slices = slices_in(interval);
        assert_eq!(slices, 10);
        assert_eq!(slices_in(250), 3, "a part slice is a slice");
        let at_most_slices = |asked: &[u64]| asked.iter().all(|ms| *ms <= WAIT_SLICE_MS);

        // normal: ten slices of 100 ms and the deadline is reached
        let (out, asked) = sleep_on_a_fake_clock(start, start + interval, slices, None, None);
        assert_eq!((out, asked), (WaitOutcome::Satisfied, vec![100; 10]));
        // what is left of the interval after a tick that took 950 ms: the
        // last slice is cut to the deadline
        let (out, asked) = sleep_on_a_fake_clock(start + 950, start + interval, slices, None, None);
        assert_eq!((out, asked), (WaitOutcome::Satisfied, vec![50]));

        // a wake: the wall clock jumps an hour during the third slice, and
        // the next tick runs at its end, not seven slices later
        let (out, asked) =
            sleep_on_a_fake_clock(start, start + interval, slices, Some((3, 3_600_000)), None);
        assert_eq!((out, asked), (WaitOutcome::Satisfied, vec![100; 3]));

        // a clock stepped back an hour during the second slice: the deadline
        // is an hour away again, and the wait still ends after one
        // interval's worth of slices
        let (out, asked) =
            sleep_on_a_fake_clock(start, start + interval, slices, Some((2, -3_600_000)), None);
        assert_eq!(out, WaitOutcome::TimedOut);
        assert_eq!(asked.len() as u64, slices);
        assert!(at_most_slices(&asked));
        assert!(asked.iter().sum::<u64>() <= interval);

        // a stop raised during the fourth slice ends the wait at its end,
        // and one asked for before the wait sleeps not at all
        let (out, asked) = sleep_on_a_fake_clock(start, start + interval, slices, None, Some(4));
        assert_eq!((out, asked), (WaitOutcome::Stopped, vec![100; 4]));
        let (out, asked) = sleep_on_a_fake_clock(start, start + interval, slices, None, Some(0));
        assert_eq!((out, asked), (WaitOutcome::Stopped, vec![]));

        // a tick that took longer than the interval: the next one is due
        let (out, asked) =
            sleep_on_a_fake_clock(start + 5 * interval, start + interval, slices, None, None);
        assert_eq!((out, asked), (WaitOutcome::Satisfied, vec![]));
        // the deadline exactly: due, no sleep
        let (out, asked) =
            sleep_on_a_fake_clock(start + interval, start + interval, slices, None, None);
        assert_eq!((out, asked), (WaitOutcome::Satisfied, vec![]));
    }

    /// int-gmrvvh#ac2: the daemon's own crawl-start stamp is read with the
    /// wrong-clock rule of the other stamps. Further than one interval
    /// ahead of now it counts as nothing recorded; nearer, it holds one
    /// interval from now and no more; at or behind now it is what it says.
    /// The hold `crawl_due_at` names follows, so a clock stepped back
    /// stalls a crawl for one interval at most.
    #[test]
    fn an_own_start_ahead_of_the_clock_holds_at_most_one_interval() {
        let now: u64 = 100_000_000;
        let interval = CRAWL_DUE_MS;
        // (stamp relative to now, what it reads as, relative to now)
        for (stamp, read_as) in [
            (None, None),
            (Some(-(interval as i64) * 4), Some(-(interval as i64) * 4)),
            (Some(-60_000), Some(-60_000)),
            (Some(0), Some(0)),
            (Some(1), Some(0)),
            (Some(60_000), Some(0)),
            (Some(interval as i64), Some(0)),
            (Some(interval as i64 + 1), None),
            (Some(3 * 3_600_000), None),
        ] {
            let on = |rel: i64| now.saturating_add_signed(rel);
            assert_eq!(
                own_start_on_clock(stamp.map(on), now),
                read_as.map(on),
                "stamp {stamp:?}"
            );
            // what holds a crawl that is otherwise due
            let mut input = reading("done", Some(now - 2 * interval), None);
            input.last_spawn_ms = own_start_on_clock(stamp.map(on), now);
            let held_until = match crawl_due_at(&input) {
                CrawlDue::Now => now,
                CrawlDue::At { at_ms, gate } => {
                    assert_eq!(gate, Gate::OwnStart, "stamp {stamp:?}");
                    at_ms
                }
                CrawlDue::Never => panic!("a readable state is never Never"),
            };
            assert!(
                held_until <= now + interval,
                "stamp {stamp:?} holds until {held_until}, past one interval"
            );
        }
    }

    /// int-gmrvvh#ac2: a tick settles the in-process stamp on the clock
    /// before anything reads it, and stores it back: a start from before a
    /// step back reads as now, and a start already counted as silent stays
    /// counted under its new stamp (or is forgotten with it).
    #[test]
    fn a_tick_settles_its_own_start_on_the_clock() {
        struct Forgotten;
        impl Drop for Forgotten {
            fn drop(&mut self) {
                forget_starts();
            }
        }
        let _forgotten = Forgotten;
        let now = 100_000_000;

        forget_starts();
        remember_start(Some(now + 60_000));
        *SILENT_COUNTED_FOR.lock().unwrap() = Some(now + 60_000);
        settle_own_start(now);
        assert_eq!(last_spawn_ms(), Some(now));
        assert_eq!(*SILENT_COUNTED_FOR.lock().unwrap(), Some(now));
        // the next start is no longer outweighed by the stamp from before
        remember_start(Some(now + 1_000));
        assert_eq!(last_spawn_ms(), Some(now + 1_000));

        // further than one interval ahead: forgotten, and so is its count
        forget_starts();
        remember_start(Some(now + 2 * CRAWL_DUE_MS));
        *SILENT_COUNTED_FOR.lock().unwrap() = Some(now + 2 * CRAWL_DUE_MS);
        settle_own_start(now);
        assert_eq!(last_spawn_ms(), None);
        assert_eq!(*SILENT_COUNTED_FOR.lock().unwrap(), None);

        // behind the clock: untouched, and so is a count for another start
        forget_starts();
        remember_start(Some(now - 60_000));
        *SILENT_COUNTED_FOR.lock().unwrap() = Some(now - 120_000);
        settle_own_start(now);
        assert_eq!(last_spawn_ms(), Some(now - 60_000));
        assert_eq!(*SILENT_COUNTED_FOR.lock().unwrap(), Some(now - 120_000));
    }

    /// int-gmrvvh#ac2: a clock step in either direction never starts two
    /// crawls. Tick one starts a crawl at `t`; before tick two the clock
    /// steps by `shift` (back or forward, small or days), and every stamp
    /// the first crawl left is where it was. While the pidfile names a
    /// live crawler, tick two starts nothing, whatever the clock says:
    /// that gate is process state (the pidfile, the process table and
    /// `.spawn.lock`, an flock in `spawn_crawl`), and no stamp enters it.
    /// `spawn_crawl` has no clock seam to test it at, so `decide` is
    /// tested: it is where the clock could get in. Once the crawl has
    /// ended, a step back holds the next start no longer than its gate
    /// would past the stamps it left (`own_start_on_clock`,
    /// `sane_updated_at`), and a step forward lets the next one start: one
    /// after another, never two side by side.
    #[test]
    fn a_clock_step_never_starts_a_second_crawl() {
        let t: u64 = 1_000_000_000_000;
        let interval = CRAWL_DUE_MS as i64;
        let hour = 3_600_000_i64;
        let shifts = [
            -3 * 24 * hour,
            -25 * hour,
            -2 * hour,
            -2 * interval,
            -interval - 1,
            -interval,
            -60_000,
            -1,
            0,
            1,
            60_000,
            interval,
            2 * hour,
            3 * 24 * hour,
        ];
        for state in [
            "running",
            "done",
            "failed",
            "cancelled",
            "blocked",
            "never_run",
        ] {
            for failures in [0, MAX_EAGER_FAILURES + 3] {
                for shift in shifts {
                    let now = t.saturating_add_signed(shift);
                    let input = |alive: bool| TickInput {
                        crawl_state: state,
                        bulk_job: false,
                        crawler_alive: alive,
                        last_completed_ms: Some(t - 2 * CRAWL_DUE_MS),
                        backfill_pending: false,
                        updated_at_ms: (state != "never_run").then_some(t),
                        now_ms: now,
                        failures,
                        failure_backoff_ms: 24 * 3_600_000,
                        staged: 0,
                        last_spawn_ms: own_start_on_clock(Some(t), now),
                        blocked_reason: None,
                        access_granted_ms: Some(t),
                    };
                    let case = format!("{state} failures {failures} shift {shift}");
                    assert!(
                        !decide(&input(true)).spawn,
                        "{case}: a second crawl beside a live one"
                    );
                    // the crawl has ended: a step back holds the next start
                    // no longer than its gate would past the stamps it left
                    // (one interval, or the backoff of a failing crawl)
                    if shift <= 0 {
                        if let CrawlDue::At { at_ms, .. } = crawl_due_at(&input(false)) {
                            let longest = backoff_ms(failures, 24 * 3_600_000).max(CRAWL_DUE_MS);
                            assert!(at_ms <= t.max(now) + longest, "{case}: held until {at_ms}");
                        }
                    }
                }
            }
        }
    }

    /// int-ahed10#ac4: `indexer` in `bite index status` carries the
    /// heartbeat's fields, its age and whether that daemon is alive, and
    /// always the same keys.
    #[test]
    fn indexer_json_carries_the_heartbeat_and_its_age() {
        let b = beat(Action::Waited, serde_json::json!({ "crawl_pid": 9 }));
        let v = indexer_json(&b, true, 65_000);
        assert_eq!(v["last_tick_ms"], 5_000);
        assert_eq!(v["age_ms"], 60_000);
        assert_eq!(v["action"], "waited");
        assert_eq!(v["pid"], 4242);
        assert_eq!(v["version"], "0.0.0-test");
        assert_eq!(v["alive"], true);
        assert_eq!(v["crawl_started_ms"], 4_000);
        assert_eq!(v["silent_failures"], 0);
        assert_eq!(v["detail"], serde_json::json!({ "crawl_pid": 9 }));
        // a clock that stepped back never shows a negative age
        assert_eq!(indexer_json(&b, false, 4_000)["age_ms"], 0);
        // nothing done and nothing started: the same keys, null where
        // there is nothing, so a reader sees one shape
        let mut bare = beat(Action::None, serde_json::Value::Null);
        bare.crawl_started_ms = None;
        let bare = indexer_json(&bare, false, 5_000);
        assert_eq!(bare.as_object().unwrap().len(), 9);
        assert!(bare["crawl_started_ms"].is_null());
        assert!(bare["detail"].is_null());
    }

    /// Only the bite binary with `daemon run` as two adjacent arguments
    /// is the indexer: the executable is read from its path's last
    /// component, and another program's `daemon run` is not this one.
    #[test]
    fn only_bite_daemon_run_is_the_indexer() {
        let bite = "/Users/x/.cargo/bin/bite";
        for (comm, args, want) in [
            (bite, "/Users/x/.cargo/bin/bite daemon run", true),
            (
                bite,
                "/Users/x/.cargo/bin/bite daemon run --interval-secs 30",
                true,
            ),
            (
                "/Applications/My App/bite",
                "/Applications/My App/bite daemon run",
                true,
            ),
            ("bite", "bite daemon run", true),
            (bite, "/Users/x/.cargo/bin/bite mcp", false),
            (bite, "/Users/x/.cargo/bin/bite daemon status", false),
            (bite, "/Users/x/.cargo/bin/bite index run", false),
            (bite, "/Users/x/.cargo/bin/bite run daemon", false),
            (
                "/target/debug/bite-crawl",
                "/target/debug/bite-crawl --crawl-worker",
                false,
            ),
            ("/usr/bin/docker", "docker run --name daemon foo", false),
            ("/usr/bin/docker", "docker daemon run", false),
            ("/usr/bin/vim", "vim daemon run", false),
            ("/usr/bin/cargo", "cargo run --bin daemon", false),
            ("", "", false),
        ] {
            assert_eq!(is_indexer_command(comm, args), want, "{comm} | {args}");
        }
    }

    /// The alive probe looks at the process behind the pid, not only at
    /// whether the pid is taken: a live process that is not the indexer,
    /// a pid that died, and a pid that was never one are all not alive.
    #[test]
    fn daemon_alive_sees_the_process_behind_the_pid() {
        // This test binary is alive, and is not `bite daemon run`.
        assert!(!daemon_alive(std::process::id()));
        assert!(!daemon_alive(0));
        assert!(!daemon_alive(u32::MAX));
        assert!(!daemon_alive(i32::MAX as u32 + 1));

        let mut sleep = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = sleep.id();
        assert!(!daemon_alive(pid), "a live process that is not the indexer");
        sleep.kill().expect("kill sleep");
        sleep.wait().expect("reap sleep");
        assert!(!daemon_alive(pid), "a pid that died");
    }

    /// The probe's pieces without a process: a dead pid is never the
    /// indexer whatever the command line would say, and when no `ps`
    /// candidate can run the answer is the safe one, alive (a recorded
    /// decision), while a `ps` that ran and said no is a no.
    #[test]
    fn alive_probe_fails_safe_only_when_nothing_ran() {
        let never = |_| false;
        let always = |_| true;
        // dead: no probe is even started
        assert_eq!(
            live_daemon_pid_from(&["/nonexistent/ps"], &never, 4242),
            None
        );
        // alive, but no ps could run: fail safe
        assert_eq!(
            live_daemon_pid_from(&["/nonexistent/ps", "/also/missing/ps"], &always, 4242),
            Some(4242)
        );
        // alive, a ps that says no: not the indexer
        assert_eq!(live_daemon_pid_from(&PS_CANDIDATES, &always, 4242), None);
        // a pid that was never one is refused before any probe
        assert_eq!(live_daemon_pid_from(&["/nonexistent/ps"], &always, 0), None);
    }

    /// Puts the stop flag back for the other tests, panic or not.
    struct Unstopped;

    impl Drop for Unstopped {
        fn drop(&mut self) {
            STOP.store(false, Ordering::SeqCst);
        }
    }

    /// int-ahed10#ac5: `bite daemon run` stops within 2 s of SIGTERM or
    /// SIGINT, also mid-tick. The waits a tick is built from end within one
    /// slice of a stop, and no other way. The sleeps a wait asks for are
    /// counted exactly, with the sleep given; the clock is consulted only
    /// where the bound is generous, since a loaded machine (a CI runner
    /// took 474 ms to sleep 300) is slow, not wrong. Every test that
    /// touches the flag is this one function, so none sees another's stop.
    #[test]
    fn a_stop_ends_every_wait_within_one_slice() {
        let _unstopped = Unstopped;
        STOP.store(false, Ordering::SeqCst);

        // What a wait asks for, counted: no clock.
        let waits =
            |ready: &dyn Fn() -> bool, max_ms: u64, step_ms: u64| -> (WaitOutcome, Vec<u64>) {
                let mut asked = Vec::new();
                let out = wait_until_sleeping(ready, max_ms, step_ms, |ms| {
                    asked.push(ms);
                    false
                });
                (out, asked)
            };
        // the bound is kept when the step does not divide it: 250 then 50,
        // never the 500 that full steps would take
        assert_eq!(
            waits(&|| false, 300, 250),
            (WaitOutcome::TimedOut, vec![250, 50])
        );
        assert_eq!(
            waits(&|| false, 120, 50),
            (WaitOutcome::TimedOut, vec![50, 50, 20])
        );
        assert_eq!(waits(&|| false, 0, 50), (WaitOutcome::TimedOut, vec![]));
        // a step of zero would spin: it is treated as one millisecond
        assert_eq!(
            waits(&|| false, 20, 0),
            (WaitOutcome::TimedOut, vec![1; 20])
        );
        // `ready` is looked at first, and after every sleep
        assert_eq!(
            waits(&|| true, 3_600_000, 250),
            (WaitOutcome::Satisfied, vec![])
        );
        let looks = std::cell::Cell::new(0);
        let third_look = || {
            looks.set(looks.get() + 1);
            looks.get() >= 3
        };
        assert_eq!(
            waits(&third_look, 3_600_000, 250),
            (WaitOutcome::Satisfied, vec![250, 250])
        );
        // a stop raised while a slice is under way ends it there
        let mut asked = Vec::new();
        let out = wait_until_sleeping(
            || false,
            3_600_000,
            250,
            |ms| {
                asked.push(ms);
                true
            },
        );
        assert_eq!((out, asked), (WaitOutcome::Stopped, vec![250]));
        // a stop already asked for: no sleep at all
        STOP.store(true, Ordering::SeqCst);
        assert_eq!(
            waits(&|| false, 3_600_000, 250),
            (WaitOutcome::Stopped, vec![])
        );
        assert_eq!(
            waits(&|| true, 3_600_000, 250),
            (WaitOutcome::Satisfied, vec![])
        );
        STOP.store(false, Ordering::SeqCst);

        // With the real sleep, where the bounds are generous. A stop asked
        // for while a long sleep is under way ends it at the next slice:
        // that loop is what sees a stop mid-tick.
        assert_eq!(wait_until(|| true, 60_000, 250), WaitOutcome::Satisfied);
        assert_eq!(wait_until(|| false, 120, 50), WaitOutcome::TimedOut);
        assert!(!sleep_unstopped(30));
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            STOP.store(true, Ordering::SeqCst);
        });
        let during = std::time::Instant::now();
        assert!(sleep_unstopped(3_600_000));
        assert!(during.elapsed() >= std::time::Duration::from_millis(50));
        assert!(
            during.elapsed() < std::time::Duration::from_secs(10),
            "a stop mid-sleep was not seen within the slices: {:?}",
            during.elapsed()
        );
        // with the flag already set nothing waits
        assert_eq!(wait_until(|| false, 3_600_000, 250), WaitOutcome::Stopped);
        assert_eq!(wait_until(|| true, 60_000, 250), WaitOutcome::Satisfied);
    }

    /// The handler itself, in a forked child so the test binary's own
    /// dispositions are left alone: one SIGTERM sets the flag and the process
    /// carries on; a second one, with the flag already set, ends it the
    /// default way, so a wedged daemon can still be stopped.
    #[test]
    fn one_signal_sets_the_flag_and_a_second_one_ends_the_process() {
        // SAFETY: between `fork` and `_exit` the child touches an atomic and
        // calls `signal`, `raise` and `_exit` only.
        unsafe {
            let first = libc::fork();
            assert!(first >= 0, "fork");
            if first == 0 {
                STOP.store(false, Ordering::SeqCst);
                if install_signal_handlers().is_err() {
                    libc::_exit(3);
                }
                libc::raise(libc::SIGTERM);
                libc::_exit(if stopped() { 0 } else { 1 });
            }
            let mut status = 0;
            assert_eq!(libc::waitpid(first, &mut status, 0), first);
            assert!(
                libc::WIFEXITED(status),
                "the child carried on past one signal: {status}"
            );
            assert_eq!(libc::WEXITSTATUS(status), 0, "and saw the stop");

            let second = libc::fork();
            assert!(second >= 0, "fork");
            if second == 0 {
                STOP.store(false, Ordering::SeqCst);
                if install_signal_handlers().is_err() {
                    libc::_exit(3);
                }
                libc::raise(libc::SIGTERM);
                libc::raise(libc::SIGTERM);
                libc::_exit(2);
            }
            let mut status = 0;
            assert_eq!(libc::waitpid(second, &mut status, 0), second);
            assert!(
                libc::WIFSIGNALED(status),
                "the second signal must end the child the default way: {status}"
            );
            assert_eq!(libc::WTERMSIG(status), libc::SIGTERM);
        }
        // the child set the flag in its own copy; this process is unstopped
        assert!(!stopped());
    }

    /// int-ahed10#ac4: each tick writes a heartbeat in the data dir with
    /// the tick time and its action. This pins the heartbeat's field set
    /// and its JSON: what a tick writes is read back as it was written,
    /// and a heartbeat from before a field existed still reads.
    #[test]
    fn heartbeat_round_trips_through_its_json() {
        let beat = Heartbeat {
            last_tick_ms: 7,
            action: Action::Spawned,
            pid: 9,
            version: "1.2.3".to_string(),
            crawl_started_ms: Some(5),
            silent_failures: 2,
            detail: serde_json::json!({ "crawl_pid": 11 }),
            by_launchd: Some(true),
            install_failures: 0,
            install_last_ms: None,
            unreadable_since_ms: None,
        };
        let text = serde_json::to_string(&beat).unwrap();
        assert_eq!(
            text,
            "{\"last_tick_ms\":7,\"action\":\"spawned\",\"pid\":9,\"version\":\"1.2.3\",\"crawl_started_ms\":5,\"silent_failures\":2,\"detail\":{\"crawl_pid\":11},\"by_launchd\":true}"
        );
        assert_eq!(serde_json::from_str::<Heartbeat>(&text).unwrap(), beat);
        // a heartbeat from before the count existed still reads
        let older: Heartbeat = serde_json::from_str(
            "{\"last_tick_ms\":7,\"action\":\"none\",\"pid\":1,\"version\":\"0.5.0\",\"crawl_started_ms\":null}",
        )
        .unwrap();
        assert_eq!(older.silent_failures, 0);
        assert!(older.detail.is_null());
        // a heartbeat from before the field existed does not say who
        // started the daemon: unknown, and not written back as a guess
        assert_eq!(older.by_launchd, None);
        assert!(!serde_json::to_string(&older)
            .unwrap()
            .contains("by_launchd"));
        // failed installs of the worker are written only while there are
        // some, and read back as written
        let failing = Heartbeat {
            install_failures: 2,
            install_last_ms: Some(6),
            unreadable_since_ms: None,
            ..beat
        };
        let text = serde_json::to_string(&failing).unwrap();
        assert!(
            text.ends_with(",\"install_failures\":2,\"install_last_ms\":6}"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Heartbeat>(&text).unwrap(), failing);
    }

    /// int-ahed10#ac2: with no crawler alive and the last completed crawl
    /// older than the refresh interval, one tick starts exactly one crawl.
    /// A missing crawl state is `never_run`; one that cannot be read,
    /// parsed, or that names no state is `unknown`, and only the first
    /// may start a crawl.
    #[test]
    fn a_missing_crawl_state_is_not_an_unreadable_one() {
        let dir = tempfile::Builder::new()
            .prefix("bite-test-crawl-state-")
            .tempdir()
            .unwrap();
        let read = || read_crawl_state_from(dir.path());
        let missing = read();
        assert_eq!(missing.state, "never_run");
        assert_eq!(missing.updated_at_ms, None);
        assert!(!missing.terminal);

        std::fs::write(dir.path().join("crawl-state.json"), b"{ not json").unwrap();
        assert_eq!(read().state, "unknown");
        std::fs::write(dir.path().join("crawl-state.json"), b"{\"job_id\":\"x\"}").unwrap();
        assert_eq!(read().state, "unknown");
        std::fs::write(dir.path().join("crawl-state.json"), b"{\"state\":7}").unwrap();
        assert_eq!(read().state, "unknown");
        std::fs::remove_file(dir.path().join("crawl-state.json")).unwrap();
        std::fs::create_dir_all(dir.path().join("crawl-state.json")).unwrap();
        assert_eq!(read().state, "unknown");
        std::fs::remove_dir(dir.path().join("crawl-state.json")).unwrap();

        let stamp = 1_791_566_600_500_u64;
        let state = format!(
            concat!(
                "{{\"job_id\":\"bulk-7\",\"state\":\"done\",\"failures\":3,",
                "\"updated_at\":\"{}\",\"mail_completed_at\":{}}}"
            ),
            chrono::DateTime::from_timestamp_millis(stamp as i64)
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
            stamp - 10_000
        );
        std::fs::write(dir.path().join("crawl-state.json"), state).unwrap();
        let seen = read();
        assert_eq!(seen.state, "done");
        assert!(seen.bulk);
        assert!(seen.terminal);
        assert_eq!(seen.failures, 3);
        assert_eq!(seen.updated_at_ms, Some(stamp));
        assert_eq!(seen.last_completed_ms, Some(stamp - 10_000));
    }

    /// dec-bj7vt1: a crawl state is moved aside only for what is in it, never
    /// for an error reading it. A table of what a read can find: the bad
    /// contents read `unknown` and `BadContent`, every I/O error on a plain
    /// file `unknown` and `ReadFailed`, a file gone mid-read `never_run`.
    #[test]
    fn a_crawl_state_read_tells_bad_content_from_a_failed_read() {
        use std::io::{Error as Io, ErrorKind};
        let oversize = vec![b' '; STATE_FILE_MAX_BYTES as usize + 1];
        let cases: Vec<(&str, std::io::Result<Vec<u8>>, &str, CrawlStateRead)> = vec![
            (
                "a state",
                Ok(br#"{"state":"done"}"#.to_vec()),
                "done",
                CrawlStateRead::Readable,
            ),
            (
                "not JSON",
                Ok(b"{ not json".to_vec()),
                "unknown",
                CrawlStateRead::BadContent,
            ),
            (
                "no state",
                Ok(br#"{"job_id":"x"}"#.to_vec()),
                "unknown",
                CrawlStateRead::BadContent,
            ),
            (
                "a state that is no string",
                Ok(br#"{"state":7}"#.to_vec()),
                "unknown",
                CrawlStateRead::BadContent,
            ),
            (
                "an empty state",
                Ok(br#"{"state":""}"#.to_vec()),
                "unknown",
                CrawlStateRead::BadContent,
            ),
            (
                "grown past the limit since the look",
                Ok(oversize),
                "unknown",
                CrawlStateRead::BadContent,
            ),
            (
                "gone mid-read",
                Err(Io::from(ErrorKind::NotFound)),
                "never_run",
                CrawlStateRead::Missing,
            ),
        ];
        // EACCES, EIO, EMFILE, ETIMEDOUT, EPERM, EINTR and a kind of no errno
        let failed_reads = [
            Io::from_raw_os_error(libc::EACCES),
            Io::from_raw_os_error(libc::EIO),
            Io::from_raw_os_error(libc::EMFILE),
            Io::from_raw_os_error(libc::ETIMEDOUT),
            Io::from_raw_os_error(libc::EPERM),
            Io::from_raw_os_error(libc::EINTR),
            Io::from(ErrorKind::Other),
        ];
        let cases = cases.into_iter().chain(failed_reads.into_iter().map(|e| {
            (
                "an I/O error",
                Err(e),
                "unknown",
                CrawlStateRead::ReadFailed,
            )
        }));
        for (what, read, state, want) in cases {
            let shown = format!("{read:?}");
            let (seen, got) = crawl_state_of_read(read);
            assert_eq!(seen.state, state, "{what}: {shown}");
            assert_eq!(got, want, "{what}: {shown}");
        }

        // What is not a plain file is bad content, through the file read.
        let dir = tempfile::Builder::new()
            .prefix("bite-test-crawl-read-")
            .tempdir()
            .unwrap();
        let path = dir.path().join("crawl-state.json");
        let read = || read_crawl_state_file(dir.path()).1;
        assert_eq!(read(), CrawlStateRead::Missing);
        std::fs::create_dir(&path).unwrap();
        assert_eq!(read(), CrawlStateRead::BadContent, "a directory");
        std::fs::remove_dir(&path).unwrap();
        let real = dir.path().join("elsewhere.json");
        std::fs::write(&real, br#"{"state":"done"}"#).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert_eq!(read(), CrawlStateRead::BadContent, "a link");
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, vec![b' '; STATE_FILE_MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(read(), CrawlStateRead::BadContent, "oversize");
        std::fs::write(&path, br#"{"state":"done"}"#).unwrap();
        assert_eq!(read(), CrawlStateRead::Readable);
    }

    /// dec-bj7vt1: a crawl state the system would not read is never moved
    /// aside, however long it has been so, and the read error ends the count
    /// of it being unreadable; one whose content is bad is moved once an
    /// interval has passed. (The only test that sets the count.)
    #[test]
    fn only_bad_content_moves_the_crawl_state_aside() {
        let dir = tempfile::Builder::new()
            .prefix("bite-test-crawl-aside-")
            .tempdir()
            .unwrap();
        let path = dir.path().join("crawl-state.json");
        std::fs::write(&path, br#"{"state":"done"}"#).unwrap();
        let now = 1_791_566_600_000_u64;
        let long_ago = now - 10 * CRAWL_DUE_MS;
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new().set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_millis(long_ago),
                ),
            )
            .unwrap();
        UNREADABLE_SINCE_MS.store(long_ago, Ordering::SeqCst);
        assert!(!look_after_unreadable(
            dir.path(),
            CrawlStateRead::ReadFailed,
            now
        ));
        assert!(path.exists(), "a file that could not be read stays");
        assert_eq!(unreadable_since_ms(), None, "and the count starts over");

        // Bad content: first seen now, held for an interval, then moved.
        assert!(!look_after_unreadable(
            dir.path(),
            CrawlStateRead::BadContent,
            now
        ));
        assert_eq!(unreadable_since_ms(), Some(now));
        assert!(path.exists());
        assert!(look_after_unreadable(
            dir.path(),
            CrawlStateRead::BadContent,
            now + CRAWL_DUE_MS
        ));
        assert!(!path.exists(), "moved aside");
        assert_eq!(unreadable_since_ms(), None);
    }

    /// What a tick concludes about the last crawl a daemon started, at the
    /// granularity the worker writes: whole seconds. A crawl that fails
    /// inside the same second it started wrote its ending, and must not
    /// be counted again as silent.
    #[test]
    fn the_last_start_is_judged_at_the_workers_granularity() {
        // A tick started a crawl at .761 past the second.
        let start = 1_796_687_702_761_u64;
        let second = 1_796_687_702_000_u64;
        let seen = |state: &str, updated_at_ms: Option<u64>| Seen {
            state: state.to_string(),
            bulk: false,
            terminal: matches!(state, "done" | "failed" | "cancelled" | "blocked"),
            last_completed_ms: None,
            backfill_edge_ms: None,
            backfill_complete: false,
            backfill_gaps: Vec::new(),
            backfill_skip: None,
            updated_at_ms,
            failures: 0,
            reason: None,
            probe: None,
        };
        // failed 200 ms after the start, in the same second: its own
        // counter has it
        assert_eq!(
            account_last_start(&seen("failed", Some(second)), false, Some(start), false),
            LastStart::EndedBadly
        );
        // done in the same second: the streak is over
        assert_eq!(
            account_last_start(&seen("done", Some(second)), false, Some(start), false),
            LastStart::EndedWell
        );
        // still going, whatever the state says
        assert_eq!(
            account_last_start(&seen("running", Some(second)), true, Some(start), false),
            LastStart::Running
        );
        // the previous crawl's ending, from the second before: this crawl
        // left nothing behind
        assert_eq!(
            account_last_start(
                &seen("failed", Some(second - 1000)),
                false,
                Some(start),
                false
            ),
            LastStart::Silent
        );
        assert_eq!(
            account_last_start(
                &seen("failed", Some(second - 1000)),
                false,
                Some(start),
                true
            ),
            LastStart::SilentCounted
        );
        assert_eq!(
            account_last_start(&seen("never_run", None), false, Some(start), false),
            LastStart::Silent
        );
        assert_eq!(
            account_last_start(&seen("running", None), false, None, false),
            LastStart::None
        );
    }

    /// int-s3zjz1: a re-probe that ends `blocked` is neither a silent
    /// failure nor one that ended badly, and it leaves the silent streak as
    /// it was, however many times it repeats, so it never pushes the next
    /// real failure toward the backoff.
    #[test]
    fn a_blocked_start_is_no_failure_of_any_kind() {
        let start = 1_796_687_702_761_u64;
        let second = 1_796_687_702_000_u64;
        let blocked = seen_from_state(Some(&json!({
            "state": "blocked", "reason": "needs_permission",
            "probe": "mail_automation:-1743", "failures": 2,
            "updated_at": chrono::DateTime::from_timestamp_millis(second as i64)
                .expect("a time")
                .to_rfc3339(),
        })));
        assert_eq!(blocked.updated_at_ms, Some(second));
        assert_eq!(
            account_last_start(&blocked, false, Some(start), false),
            LastStart::Blocked
        );
        // the streak a re-probe finds is the streak it leaves, and a
        // hundred re-probes in a row add nothing
        let mut silent = 2;
        for _ in 0..100 {
            silent = silent_after(
                account_last_start(&blocked, false, Some(start), false),
                silent,
            );
        }
        assert_eq!(silent, 2);
        assert_eq!(silent_after(LastStart::Blocked, 0), 0);
        // for comparison: a start that left nothing adds one, a crawl that
        // ended well ends the streak
        assert_eq!(silent_after(LastStart::Silent, 2), 3);
        assert_eq!(silent_after(LastStart::EndedWell, 2), 0);
        assert_eq!(silent_after(LastStart::EndedBadly, 2), 2);
        // a block from before this start is this start's silence
        let older = Seen {
            updated_at_ms: Some(second - 1000),
            ..seen_from_state(Some(&json!({ "state": "blocked" })))
        };
        assert_eq!(
            account_last_start(&older, false, Some(start), false),
            LastStart::Silent
        );
    }

    /// int-gmrvvh#ac5: a failed install of the crawl worker climbs the
    /// failure ladder from its first rung, 15 minutes, doubling up to the
    /// cap, so a missing toolchain is not tried every minute.
    #[test]
    fn install_hold_climbs_the_failure_ladder() {
        const MIN_MS: u64 = 60_000;
        for (failures, want) in [
            (1, 15 * MIN_MS),
            (2, 30 * MIN_MS),
            (3, 60 * MIN_MS),
            (4, 2 * 3_600_000),
            (6, 8 * 3_600_000),
            (8, DAY_MS),
            (60, DAY_MS),
        ] {
            assert_eq!(
                install_hold_ms(failures, DAY_MS),
                want,
                "failures {failures}"
            );
        }
        assert_eq!(install_hold_ms(3, 20 * MIN_MS), 20 * MIN_MS, "the cap wins");
    }

    /// int-gmrvvh#ac3, int-gmrvvh#ac5: when a tick starts an install of the
    /// crawl worker.
    #[test]
    fn install_due_waits_for_the_ladder_and_never_runs_two() {
        use crate::helper::WorkerState::{Missing, Ready, Stale};
        const MIN_MS: u64 = 60_000;
        let now = 1_000 * DAY_MS;
        let cap = DAY_MS;
        for (state, alive, failures, last, want, why) in [
            (Ready, false, 0, None, false, "the worker is this bite's"),
            (
                Ready,
                false,
                3,
                Some(now - DAY_MS),
                false,
                "ready wins over the book",
            ),
            (Missing, true, 0, None, false, "an install is alive"),
            (
                Stale,
                true,
                2,
                Some(now - DAY_MS),
                false,
                "an install is alive",
            ),
            (Missing, false, 0, None, true, "no failure yet: at once"),
            (
                Stale,
                false,
                0,
                None,
                true,
                "another bite's worker: at once",
            ),
            (
                Missing,
                false,
                1,
                Some(now - 14 * MIN_MS),
                false,
                "inside 15 min",
            ),
            (
                Missing,
                false,
                1,
                Some(now - 15 * MIN_MS),
                true,
                "15 min passed",
            ),
            (
                Missing,
                false,
                2,
                Some(now - 29 * MIN_MS),
                false,
                "inside 30 min",
            ),
            (
                Missing,
                false,
                2,
                Some(now - 30 * MIN_MS),
                true,
                "30 min passed",
            ),
            (
                Missing,
                false,
                1,
                None,
                true,
                "a failure with no time holds nothing",
            ),
            (
                Missing,
                false,
                1,
                Some(now + 5 * MIN_MS),
                false,
                "a step back holds",
            ),
            (
                Missing,
                false,
                1,
                Some(now + 2 * DAY_MS),
                true,
                "a wrong clock holds nothing",
            ),
        ] {
            assert_eq!(
                install_due(state, alive, failures, last, now, cap),
                want,
                "{why}: {state:?} alive {alive} failures {failures} last {last:?}"
            );
        }
    }

    /// int-gmrvvh#ac3, int-gmrvvh#ac5: one tick's install rule: an install
    /// that ended with no worker is a failure on the ladder, `failed` stays
    /// on the heartbeat until the worker is ready, and a ready worker
    /// resets it.
    #[test]
    fn install_step_books_failures_and_resets_on_success() {
        use crate::helper::WorkerState::{Missing, Ready, Stale};
        const MIN_MS: u64 = 60_000;
        let now = 1_000 * DAY_MS;
        let cap = DAY_MS;
        let clean = InstallBook {
            failures: 0,
            last_ms: None,
        };
        let one = InstallBook {
            failures: 1,
            last_ms: Some(now - MIN_MS),
        };
        let old_one = InstallBook {
            failures: 1,
            last_ms: Some(now - 20 * MIN_MS),
        };
        // (state, alive, ended, crawl due, book) → (book, start, word)
        let cases = [
            (
                Missing,
                false,
                false,
                true,
                clean,
                clean,
                true,
                Some("installing"),
            ),
            (Missing, false, false, false, clean, clean, false, None),
            (
                Stale,
                true,
                false,
                true,
                clean,
                clean,
                false,
                Some("installing"),
            ),
            (
                Missing,
                false,
                true,
                true,
                clean,
                InstallBook {
                    failures: 1,
                    last_ms: Some(now),
                },
                false,
                Some("failed"),
            ),
            (Missing, false, false, true, one, one, false, Some("failed")),
            (
                Missing,
                false,
                false,
                false,
                one,
                one,
                false,
                Some("failed"),
            ),
            (
                Missing,
                false,
                false,
                true,
                old_one,
                old_one,
                true,
                Some("installing"),
            ),
            (Ready, false, true, true, one, clean, false, None),
            (Ready, true, false, true, old_one, clean, false, None),
        ];
        for (state, alive, ended, due, book, want_book, want_start, want_word) in cases {
            let step = install_step(state, alive, ended, due, book, now, cap);
            assert_eq!(
                step,
                InstallStep {
                    book: want_book,
                    start: want_start,
                    word: want_word,
                },
                "{state:?} alive {alive} ended {ended} due {due} {book:?}"
            );
        }
    }

    /// The install a daemon started is known by its `ps` lines: the bite
    /// binary with `install-helper` among its arguments, and not a zombie.
    #[test]
    fn an_install_process_is_bite_install_helper_and_not_a_zombie() {
        let args = "/opt/bite/bin/bite install-helper --force";
        assert!(is_install_process("S    /opt/bite/bin/bite", args));
        assert!(is_install_process("R+ /Applications/My Tools/bite", args));
        assert!(
            !is_install_process("Z    /opt/bite/bin/bite", args),
            "exited"
        );
        assert!(!is_install_process(
            "S /opt/bite/bin/bite",
            "/opt/bite/bin/bite daemon run"
        ));
        assert!(!is_install_process(
            "S /usr/bin/swift",
            "swift build install-helper"
        ));
        assert!(!is_install_process("", args), "no process");
    }

    /// The heartbeat before this field reads as no failed install, and one
    /// with none recorded leaves its time out.
    #[test]
    fn a_heartbeat_without_install_fields_reads_as_none() {
        let old: Heartbeat = serde_json::from_value(json!({
            "last_tick_ms": 1, "action": "none", "pid": 2, "version": "0.5.0",
            "crawl_started_ms": null,
        }))
        .unwrap();
        assert_eq!(old.install_failures, 0);
        assert_eq!(old.install_last_ms, None);
        let written = serde_json::to_value(&old).unwrap();
        assert!(written.get("install_last_ms").is_none(), "{written}");
        let back: Heartbeat = serde_json::from_value(json!({
            "last_tick_ms": 1, "action": "none", "pid": 2, "version": "0.6.0",
            "crawl_started_ms": null, "install_failures": 2, "install_last_ms": 9,
        }))
        .unwrap();
        assert_eq!((back.install_failures, back.install_last_ms), (2, Some(9)));
    }
}
