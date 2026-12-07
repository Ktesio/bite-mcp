//! The resident indexer. `bite daemon run` keeps the entity index current
//! with no MCP client open and no command run: one tick reads the on-disk
//! crawl state and the crawler's liveness, decides, starts a crawl the way
//! `index rebuild` does, ingests staged batches and writes a heartbeat.
//!
//! Everything that decides is a pure function of what a tick read, so the
//! rules are table-tested with no process, clock or data dir.
//!
//! The pieces arrive one task at a time; until the run loop wires them
//! into the CLI, some are reachable only from tests.
#![allow(dead_code)]

/// Gap between ticks.
pub const TICK_MS: u64 = 60_000;

/// How old the last completed crawl may be before a tick starts a delta
/// crawl.
pub const CRAWL_DUE_MS: u64 = 15 * 60_000;

/// How long a cancelled crawl holds the indexer, and the least time
/// between the crawl state's last word and the next crawl: one crawl
/// interval, counted from the crawl state's timestamp.
pub const CANCEL_HOLD_MS: u64 = CRAWL_DUE_MS;

/// Consecutive crawl failures after which a tick no longer starts a crawl
/// eagerly: the bound the lazy spawn in `index::auto_refresh_if_stale`
/// uses against a crash loop.
pub const MAX_EAGER_FAILURES: u64 = 5;

/// What one tick read before deciding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickInput<'a> {
    /// `state` of `crawl-state.json`: one of the worker's states (running,
    /// done, failed, cancelled, waiting_mail), `never_run` when there is
    /// no crawl state, or `unknown` when the file cannot be read or
    /// parsed. `unknown` never starts a crawl.
    pub crawl_state: &'a str,
    /// The state's `job_id` is a bulk job's (`bulk-*`). Bulk workers share
    /// the crawl state's writer, so their timestamp says nothing about
    /// crawls.
    pub bulk_job: bool,
    /// A live `bite-crawl` owns the pidfile.
    pub crawler_alive: bool,
    /// The crawl state's `mail_completed_at`: when a crawl last completed.
    pub last_completed_ms: Option<u64>,
    /// The crawl state's `updated_at`, as epoch ms.
    pub updated_at_ms: Option<u64>,
    pub now_ms: u64,
    /// The crawl state's consecutive-failure counter.
    pub failures: u64,
    /// How long a crawl that keeps failing is left alone once the eager
    /// bound is spent: `auto_refresh_hours`, so one setting governs the
    /// lazy path and this one.
    pub failure_backoff_ms: u64,
    /// Top-level staged batches waiting for ingest.
    pub staged: usize,
    /// When this process last started a crawl, if it did. A worker that
    /// dies before writing any state leaves the crawl state untouched, so
    /// only the starter remembers the attempt.
    pub last_spawn_ms: Option<u64>,
}

/// What the tick does about what it read.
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

/// Whether no crawler being alive calls for starting one.
fn crawl_due(input: &TickInput) -> bool {
    // A state that cannot be read is not "never run": leave Mail alone
    // until a person looks.
    if input.crawl_state == "unknown" {
        return false;
    }
    // Spacing, and with it the cancel hold: a crawl starts only once the
    // crawl state is a whole interval old, so a crawl that fails at once
    // is not retried on every tick (the lazy path's cooldown), and a
    // cancel holds for that interval whatever came before it.
    if !elapsed(input.now_ms, input.updated_at_ms, CANCEL_HOLD_MS) {
        return false;
    }
    if !input
        .last_spawn_ms
        .is_none_or(|at| elapsed(input.now_ms, Some(at), CRAWL_DUE_MS))
    {
        return false;
    }
    // A crash loop backs off for the configured stretch, as the lazy path
    // does, counted from this process's last start when it has one: bulk
    // jobs rewrite the crawl state and would otherwise postpone the retry
    // for as long as they run. With nothing to count from at all, it
    // holds: never hammer Mail on a state that cannot be read.
    if input.failures >= MAX_EAGER_FAILURES {
        let counted_from = match (input.last_spawn_ms, input.updated_at_ms) {
            (Some(at), _) => Some(at),
            (None, Some(at)) if !input.bulk_job => Some(at),
            // A bulk job's timestamp says nothing about crawls: one try,
            // remembered from here on.
            (None, Some(_)) => return true,
            (None, None) => return false,
        };
        return elapsed(input.now_ms, counted_from, input.failure_backoff_ms);
    }
    elapsed(input.now_ms, input.last_completed_ms, CRAWL_DUE_MS)
}

/// `now - then >= span`, with no `then` (nothing recorded yet) always
/// true. A stamp further ahead of now than one crawl interval was written
/// by a wrong clock and counts as nothing recorded; one a little ahead (a
/// clock step) is never due.
fn elapsed(now_ms: u64, then_ms: Option<u64>, span_ms: u64) -> bool {
    match then_ms {
        None => true,
        Some(then) if then > now_ms.saturating_add(CRAWL_DUE_MS) => true,
        Some(then) => now_ms.saturating_sub(then) >= span_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;
    const DAY_MS: u64 = 24 * 3_600_000;
    const DAY: i64 = 24 * HOUR;
    const NOW: u64 = 1_800_000_000_000;

    /// An epoch-ms stamp `ago` before NOW; a negative `ago` is after it.
    fn stamp(ago: i64) -> Option<u64> {
        Some((NOW as i64 - ago) as u64)
    }

    /// One row: what the tick read, and what it should do. Unnamed fields
    /// take the quiet defaults: not a bulk job, no crawler alive, no
    /// failures, a day's backoff, nothing staged, no ingest, no crawl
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
        backoff_ms: u64,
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
                backoff_ms: DAY_MS,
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

        fn backoff(mut self, backoff_ms: u64) -> Self {
            self.backoff_ms = backoff_ms;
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
    /// read, the crawl state (its state, job, watermark, timestamp and
    /// failure count), whether a crawler is alive, the staged batch count,
    /// the failure backoff, when this process last started a crawl and the
    /// time, with no process, clock or data dir.
    #[test]
    fn decide_table() {
        let cases = [
            Case::new("never run, nothing alive: crawl", "never_run", None, None, true),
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
                "left running, no crawler alive, a minute ago: wait, it may have just died",
                "running",
                Some(9 * HOUR),
                Some(MIN),
                false,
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
                "cancelled 20 minutes ago after five failures: the hold is over, the backoff is not",
                "cancelled",
                Some(2 * HOUR),
                Some(20 * MIN),
                false,
            )
            .failures(5),
            Case::new(
                "cancelled 25 hours ago after five failures: one more try",
                "cancelled",
                Some(30 * HOUR),
                Some(25 * HOUR),
                true,
            )
            .failures(5),
            Case::new(
                "cancelled with a timestamp a minute ahead (clock stepped back): held",
                "cancelled",
                Some(2 * HOUR),
                Some(-MIN),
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
                "five failures in a row, the last an hour ago: backed off",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                false,
            )
            .failures(5),
            Case::new(
                "five failures in a row, the last a day less a millisecond ago: still backed off",
                "failed",
                Some(2 * HOUR),
                Some(DAY - 1),
                false,
            )
            .failures(5),
            Case::new(
                "five failures in a row, the last exactly a day ago: one more try",
                "failed",
                Some(2 * HOUR),
                Some(DAY),
                true,
            )
            .failures(5),
            Case::new(
                "five failures with a timestamp an hour ahead (clock stepped back): as good as missing",
                "failed",
                Some(2 * HOUR),
                Some(-HOUR),
                true,
            )
            .failures(5),
            Case::new(
                "five failures with no timestamp to count from: held",
                "failed",
                Some(2 * HOUR),
                None,
                false,
            )
            .failures(5),
            Case::new(
                "four failures in a row, the last an hour ago: still eager",
                "failed",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .failures(4),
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
                "five failures with a two-hour backoff, the last three hours ago: one more try",
                "failed",
                Some(2 * HOUR),
                Some(3 * HOUR),
                true,
            )
            .failures(5)
            .backoff(2 * 3_600_000),
            Case::new(
                "five failures under a bulk job's state an hour ago, nothing started here: one try",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .bulk()
            .failures(5),
            Case::new(
                "five failures under a bulk job's state, a crawl started here an hour ago: backed off from that start",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                false,
            )
            .bulk()
            .failures(5)
            .started(HOUR),
            Case::new(
                "five failures under a bulk job's state, a crawl started here 25 hours ago: one more try",
                "done",
                Some(2 * HOUR),
                Some(HOUR),
                true,
            )
            .bulk()
            .failures(5)
            .started(DAY + HOUR),
            Case::new(
                "a crawl started a minute ago died before writing state: not again at once",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                false,
            )
            .started(MIN),
            Case::new(
                "a crawl that died before writing state, started 15 minutes ago: crawl",
                "done",
                Some(2 * HOUR),
                Some(2 * HOUR),
                true,
            )
            .started(15 * MIN),
            Case::new(
                "watermark a minute ahead (a clock step): never due",
                "done",
                Some(-MIN),
                Some(HOUR),
                false,
            ),
            Case::new(
                "watermark an hour ahead (a clock that was wrong): as good as missing",
                "done",
                Some(-HOUR),
                Some(2 * HOUR),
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
                failure_backoff_ms: c.backoff_ms,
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
}
