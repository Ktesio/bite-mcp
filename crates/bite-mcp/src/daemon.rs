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

/// Consecutive crawl failures after which a tick no longer starts a crawl
/// eagerly: the bound the lazy spawn in `index::auto_refresh_if_stale`
/// uses against a crash loop.
pub const MAX_EAGER_FAILURES: u64 = 5;

/// How long a crawl that keeps failing is left alone once the eager bound
/// is spent: a day counted from the last crawl state, as in the lazy path.
pub const FAILURE_BACKOFF_MS: u64 = 24 * 3_600_000;

/// What one tick read before deciding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickInput<'a> {
    /// `state` of `crawl-state.json`, or `never_run` when there is none.
    pub crawl_state: &'a str,
    /// A live `bite-crawl` owns the pidfile.
    pub crawler_alive: bool,
    /// The crawl state's `mail_completed_at`: when a crawl last completed.
    pub last_completed_ms: Option<u64>,
    /// The crawl state's `updated_at`, as epoch ms.
    pub updated_at_ms: Option<u64>,
    pub now_ms: u64,
    /// The crawl state's consecutive-failure counter.
    pub failures: u64,
    /// Top-level staged batches waiting for ingest.
    pub staged: usize,
}

/// What the tick does about what it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickPlan {
    pub spawn: bool,
    pub ingest: bool,
}

/// The tick's decision. A live crawler is never spawned beside; whatever
/// it stages is ingested while it runs. With no crawler alive, a crawl is
/// started when one is due (see `crawl_due`).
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
    // A crash loop backs off to a day since the last attempt.
    if input.failures >= MAX_EAGER_FAILURES {
        return elapsed(input.now_ms, input.updated_at_ms, FAILURE_BACKOFF_MS);
    }
    // A cancel is the user's: it holds for one interval, counted from it.
    if input.crawl_state == "cancelled" && !elapsed(input.now_ms, input.updated_at_ms, CRAWL_DUE_MS)
    {
        return false;
    }
    elapsed(input.now_ms, input.last_completed_ms, CRAWL_DUE_MS)
}

/// `now - then >= span`, with no `then` (nothing recorded yet) always
/// true. A `then` in the future (a clock step) is never due.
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
    const NOW: u64 = 1_800_000_000_000;

    /// An epoch-ms stamp `ago` before NOW; a negative `ago` is after it.
    fn stamp(ago: i64) -> Option<u64> {
        Some((NOW as i64 - ago) as u64)
    }

    struct Case {
        name: &'static str,
        state: &'static str,
        alive: bool,
        /// `mail_completed_at`, as ms before NOW (negative: after it).
        completed_ago: Option<i64>,
        /// crawl-state `updated_at`, as ms before NOW (negative: after it).
        updated_ago: Option<i64>,
        failures: u64,
        staged: usize,
        spawn: bool,
        ingest: bool,
    }

    /// int-ahed10#ac3: the tick decision is a pure function of the crawl
    /// state, crawler liveness, the last completed watermark, now and the
    /// consecutive failures.
    #[test]
    fn decide_table() {
        let cases = [
            Case {
                name: "never run, nothing alive: crawl",
                state: "never_run",
                alive: false,
                completed_ago: None,
                updated_ago: None,
                failures: 0,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "completed a minute ago: wait",
                state: "done",
                alive: false,
                completed_ago: Some(MIN),
                updated_ago: Some(MIN),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "completed 14 minutes ago: wait",
                state: "done",
                alive: false,
                completed_ago: Some(14 * MIN),
                updated_ago: Some(14 * MIN),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "completed 15 minutes ago: crawl",
                state: "done",
                alive: false,
                completed_ago: Some(15 * MIN),
                updated_ago: Some(15 * MIN),
                failures: 0,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "a crawler is alive and the index is stale: never a second crawl",
                state: "running",
                alive: true,
                completed_ago: Some(9 * HOUR),
                updated_ago: Some(MIN),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "a crawler is alive and batches are staged: ingest only",
                state: "running",
                alive: true,
                completed_ago: Some(9 * HOUR),
                updated_ago: Some(MIN),
                failures: 0,
                staged: 2,
                spawn: false,
                ingest: true,
            },
            Case {
                name: "cancelled a minute ago: held for one interval",
                state: "cancelled",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(MIN),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "cancelled a minute ago with staged batches: no crawl, ingest anyway",
                state: "cancelled",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(MIN),
                failures: 0,
                staged: 1,
                spawn: false,
                ingest: true,
            },
            Case {
                name: "cancelled 20 minutes ago: the hold is over",
                state: "cancelled",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(20 * MIN),
                failures: 0,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "cancelled with no timestamp: nothing to hold on",
                state: "cancelled",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: None,
                failures: 0,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "five failures in a row, the last an hour ago: backed off for a day",
                state: "failed",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(HOUR),
                failures: 5,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "five failures in a row, the last 25 hours ago: one more try",
                state: "failed",
                alive: false,
                completed_ago: Some(30 * HOUR),
                updated_ago: Some(25 * HOUR),
                failures: 5,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "four failures in a row: still eager",
                state: "failed",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(HOUR),
                failures: 4,
                staged: 0,
                spawn: true,
                ingest: false,
            },
            Case {
                name: "five failures with staged batches: no crawl, ingest anyway",
                state: "failed",
                alive: false,
                completed_ago: Some(2 * HOUR),
                updated_ago: Some(HOUR),
                failures: 9,
                staged: 1,
                spawn: false,
                ingest: true,
            },
            Case {
                name: "watermark in the future (clock step): never due",
                state: "done",
                alive: false,
                completed_ago: Some(-HOUR),
                updated_ago: Some(HOUR),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
            Case {
                name: "nothing alive, nothing due, nothing staged: none",
                state: "done",
                alive: false,
                completed_ago: Some(5 * MIN),
                updated_ago: Some(5 * MIN),
                failures: 0,
                staged: 0,
                spawn: false,
                ingest: false,
            },
        ];
        for c in cases {
            let input = TickInput {
                crawl_state: c.state,
                crawler_alive: c.alive,
                last_completed_ms: c.completed_ago.and_then(stamp),
                updated_at_ms: c.updated_ago.and_then(stamp),
                now_ms: NOW,
                failures: c.failures,
                staged: c.staged,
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
