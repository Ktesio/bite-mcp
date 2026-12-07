//! The resident indexer. `bite daemon run` keeps the entity index current
//! with no MCP client open and no command run: one tick reads the on-disk
//! crawl state and the crawler's liveness, decides, starts a crawl the way
//! `index rebuild` does, ingests staged batches and writes a heartbeat.
//!
//! Everything that decides is a pure function of what a tick read, so the
//! rules are table-tested with no process, clock or data dir. Until the
//! run loop wires this module into the CLI, only tests reach it.

/// Gap between ticks.
#[allow(dead_code)] // read by the run loop, which a later task of the slice adds
pub const TICK_MS: u64 = 60_000;

/// How old the last completed crawl may be before a tick starts a delta
/// crawl. The last of the gates a crawl passes; see `crawl_due`.
#[cfg_attr(not(test), allow(dead_code))]
pub const CRAWL_DUE_MS: u64 = 15 * 60_000;

/// The least time between the crawl state's last word and the next crawl.
/// With no crawler alive that spacing is also the whole of a cancel's
/// hold: one crawl interval, counted from the cancel.
#[cfg_attr(not(test), allow(dead_code))]
pub const CANCEL_HOLD_MS: u64 = CRAWL_DUE_MS;

/// Consecutive crawl failures after which a crawl is no longer started
/// eagerly. One number with the lazy spawn in `index::auto_refresh_if_stale`,
/// which retries a failed crawl below it and not at it.
#[cfg_attr(not(test), allow(dead_code))]
pub const MAX_EAGER_FAILURES: u64 = 5;

/// What one tick read before deciding.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickInput<'a> {
    /// `state` of `crawl-state.json`: one of the worker's states (running,
    /// done, failed, cancelled, waiting_mail), `never_run` when there is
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
    /// The crawl state's `updated_at`, as epoch ms.
    pub updated_at_ms: Option<u64>,
    pub now_ms: u64,
    /// The crawl state's consecutive-failure counter, with any attempt the
    /// caller saw end without writing a terminal state.
    pub failures: u64,
    /// The most a failing crawl is left alone: `auto_refresh_hours`, so one
    /// setting governs the lazy path and this one.
    pub failure_backoff_ms: u64,
    /// Top-level staged batches waiting for ingest.
    pub staged: usize,
    /// When this process last started a crawl, if it did. A worker that
    /// dies before writing any state leaves the crawl state untouched, so
    /// only the starter remembers the attempt.
    pub last_spawn_ms: Option<u64>,
}

/// What the tick does about what it read.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickPlan {
    pub spawn: bool,
    pub ingest: bool,
}

/// The tick's decision. A live crawler is never spawned beside; whatever
/// it stages is ingested while it runs. With no crawler alive, a crawl is
/// started when one is due (see `crawl_due`). The `blocked` state the
/// permission intent adds follows these same rules until it gets a branch
/// of its own there.
#[cfg_attr(not(test), allow(dead_code))]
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

/// Whether no crawler being alive calls for starting one. Three gates, in
/// order: the crawl state is readable, a whole interval has passed since
/// the crawl state's last word and since this process's last start, and
/// a failing crawl has waited out its backoff. Only then the watermark.
fn crawl_due(input: &TickInput) -> bool {
    // A state that cannot be read is not "never run": leave Mail alone
    // until a person looks.
    if input.crawl_state == "unknown" {
        return false;
    }
    // Spacing: a crawl starts only once the crawl state is a whole
    // interval old, so a crawl that fails at once is not retried on every
    // tick, and a cancel holds for that interval whatever came before it.
    if !elapsed(input.now_ms, input.updated_at_ms, CANCEL_HOLD_MS) {
        return false;
    }
    // The lazy path's cooldown, from this process's own last start: a
    // worker that dies before writing any state leaves the crawl state as
    // it was, so only this gate spaces the next attempt.
    if let Some(started) = input.last_spawn_ms {
        if !elapsed(input.now_ms, Some(started), CRAWL_DUE_MS) {
            return false;
        }
    }
    // A cancel is never held for the failure backoff: the spacing above is
    // its whole hold.
    if input.failures >= MAX_EAGER_FAILURES && input.crawl_state != "cancelled" {
        // Counted from whichever is later, this process's last start or
        // the last failure in the state: another process may have failed
        // since. A bulk job's timestamp dates no crawl, and a state with
        // nothing to count from dates nothing: one try, which the spacing
        // above bounds.
        let counted_from = match (input.last_spawn_ms, input.updated_at_ms) {
            (Some(started), Some(stamp)) if !input.bulk_job => Some(started.max(stamp)),
            (Some(started), _) => Some(started),
            (None, Some(stamp)) if !input.bulk_job => Some(stamp),
            _ => return true,
        };
        return elapsed(
            input.now_ms,
            counted_from,
            backoff_ms(input.failures, input.failure_backoff_ms),
        );
    }
    watermark_due(input.now_ms, input.last_completed_ms)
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

/// Whether the last completed crawl is old enough, or absent, to crawl
/// again. A watermark further ahead than one interval was written by a
/// wrong clock and counts as nothing recorded; one a little ahead (a
/// clock step) is never due.
fn watermark_due(now_ms: u64, watermark_ms: Option<u64>) -> bool {
    match watermark_ms {
        None => true,
        Some(watermark) if watermark > now_ms.saturating_add(CRAWL_DUE_MS) => true,
        Some(watermark) => now_ms.saturating_sub(watermark) >= CRAWL_DUE_MS,
    }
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
    /// of the attempt, so the next process reads it back from here.
    pub crawl_started_ms: Option<u64>,
    /// What the tick did: the crawl pid, the ingest numbers, or the error.
    pub detail: serde_json::Value,
}

#[allow(dead_code)] // read by the run loop, a later task of the slice adds
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn heartbeat_path() -> std::path::PathBuf {
    bite_core::config::data_dir().join("indexer-state.json")
}

/// Replace the heartbeat so a reader or a kill never sees a half-written
/// file: a 0600 sibling, synced, then renamed over the destination.
#[allow(dead_code)] // written by the run loop, a later task of the slice adds
pub fn write_heartbeat(beat: &Heartbeat) -> std::io::Result<()> {
    write_heartbeat_to(&heartbeat_path(), beat)
}

/// `write_heartbeat` into any path, so the write itself is testable
/// without the data dir.
#[cfg_attr(not(test), allow(dead_code))]
fn write_heartbeat_to(path: &std::path::Path, beat: &Heartbeat) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(serde_json::to_string(beat)?.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

/// The heartbeat at `path`, when there is a readable one.
pub fn read_heartbeat(path: &std::path::Path) -> Option<Heartbeat> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The one word for what a tick did, the heaviest first.
#[cfg_attr(not(test), allow(dead_code))] // named by the run loop, a later task of the slice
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

/// `indexer` for `bite index status`: the heartbeat's fields, its age and
/// whether the daemon that wrote it is still up. Pure; the caller probes.
pub fn indexer_json(beat: &Heartbeat, alive: bool, now_ms: u64) -> serde_json::Value {
    use serde_json::json;

    let mut out = json!({
        "last_tick_ms": beat.last_tick_ms,
        "age_ms": now_ms.saturating_sub(beat.last_tick_ms),
        "action": beat.action,
        "pid": beat.pid,
        "version": beat.version,
        "crawl_started_ms": beat.crawl_started_ms,
        "alive": alive,
    });
    if !beat.detail.is_null() {
        out["detail"] = beat.detail.clone();
    }
    out
}

/// Does this `ps -o command=` line belong to the indexer? The line is the
/// bite binary's path followed by its arguments. An MCP server runs the
/// same binary, so both words must appear among the arguments.
pub fn daemon_command_line(ps_line: &str) -> bool {
    let args: Vec<&str> = ps_line.split_whitespace().skip(1).collect();
    args.contains(&"daemon") && args.contains(&"run")
}

/// Absolute `ps` candidates, in preference order: never PATH, the same
/// hardening as the crawl liveness probe.
const PS_CANDIDATES: [&str; 2] = ["/bin/ps", "/usr/bin/ps"];

/// Is the daemon process that wrote `pid` still up? Fails safe (true)
/// when no probe could run, as the crawl probe does.
pub fn daemon_alive(pid: u32) -> bool {
    if !crate::index::pid_alive(pid as i32) {
        return false;
    }
    for ps in PS_CANDIDATES {
        if let Ok(out) = std::process::Command::new(ps)
            .args(["-o", "command=", "-p", &pid.to_string()])
            .output()
        {
            return daemon_command_line(&String::from_utf8_lossy(&out.stdout));
        }
    }
    true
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
                spawn,
                ingest: false,
            }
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
                "cancelled with a timestamp an hour ahead: still held, a cancel is not voided by a wrong clock",
                "cancelled",
                Some(2 * HOUR),
                Some(-HOUR),
                false,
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
                updated_at_ms: c.updated_ago.and_then(stamp),
                now_ms: NOW,
                failures: c.failures,
                failure_backoff_ms: c.backoff_cap_ms,
                staged: c.staged,
                last_spawn_ms: c.started_ago.and_then(stamp),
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
            detail,
        }
    }

    /// int-ahed10#ac4: each tick's heartbeat names one action, and what it
    /// holds is what `bite index status` shows under `indexer`.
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
        assert_eq!(serde_json::to_value(Action::Spawned).unwrap(), "spawned");
        assert_eq!(serde_json::to_value(Action::None).unwrap(), "none");
    }

    /// int-ahed10#ac4: each tick writes a heartbeat in the data dir, and
    /// the file is never seen half-written.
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
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["indexer-state.json"], "no temporary left behind");
        std::fs::write(&path, b"{not json").unwrap();
        assert!(
            read_heartbeat(&path).is_none(),
            "an unreadable file is no heartbeat"
        );
    }

    /// int-ahed10#ac4: `indexer` in `bite index status` carries the
    /// heartbeat's fields, its age and whether that daemon is alive.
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
        assert_eq!(v["detail"], serde_json::json!({ "crawl_pid": 9 }));
        // a clock that stepped back never shows a negative age
        assert_eq!(indexer_json(&b, false, 4_000)["age_ms"], 0);
        // no detail: no key. A daemon that never started a crawl: null,
        // not a missing key, so readers see one shape.
        let mut never_started = beat(Action::None, serde_json::Value::Null);
        never_started.crawl_started_ms = None;
        let bare = indexer_json(&never_started, false, 5_000);
        assert!(bare.get("detail").is_none(), "got: {bare}");
        assert_eq!(bare.as_object().unwrap().len(), 7);
        assert!(bare["crawl_started_ms"].is_null());
    }

    /// int-ahed10#ac4: only a `bite daemon run` command line counts as the
    /// indexer; the same binary running an MCP server does not.
    #[test]
    fn daemon_command_line_needs_both_words_as_arguments() {
        for (line, want) in [
            ("/Users/x/.cargo/bin/bite daemon run", true),
            (
                "/Users/x/.cargo/bin/bite daemon run --interval-secs 30",
                true,
            ),
            ("bite daemon run", true),
            ("/Applications/My App/bite daemon run", true),
            ("/Users/x/.cargo/bin/bite mcp", false),
            ("/Users/x/.cargo/bin/bite daemon status", false),
            ("/opt/run/bite mcp", false),
            ("/Users/x/daemon/bin/bite index status", false),
            ("", false),
        ] {
            assert_eq!(daemon_command_line(line), want, "{line:?}");
        }
    }
}
