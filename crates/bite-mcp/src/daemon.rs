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
}
