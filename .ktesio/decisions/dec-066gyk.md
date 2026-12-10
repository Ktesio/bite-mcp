+++
id = "dec-066gyk"
kind = "decision"
title = "A backfill window counts toward the retry cap only when at least one of its mailboxes was walked; the gap bound is..."
created = "2026-12-10"
links = ["implements:int-qb8863", "depends_on:dec-pr2064", "depends_on:dec-aqxk9y"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/daemon.rs", "docs/protocol.md"]
tags = ["mail", "resilience", "schema"]
subject = "backfill retry cap counting"
+++

...40, fenced to Rust

Review fix F1/F5/F6 of slc-t0kfhy. `BackfillProgress.windowEnded` returns before the cap when `walked == 0`: a window where every mailbox was skipped is Mail busy or down, not an unreadable mailbox, so it neither counts nor clears a running count, and ends the crawl's backfill like any skipped window (edge kept). Only `walked > 0 && skipped > 0` at the edge counts. Without this, three crawls with Mail stalled crossed the oldest window and its mail was never retried. `BackfillSkips.maxGaps` (Swift) and `MAX_BACKFILL_GAPS` (Rust reader) are 40, above the 37 backfill windows of the longest plan (a delta's bottom two days below now to the 365-day horizon), so no gap of one pass is dropped; `skipCap`/`BACKFILL_SKIP_CAP` = 3. A Rust unit test in daemon.rs reads MailCrawler.swift and asserts both numbers equal the Rust constants. Supersedes the "at most 35" of dec-pr2064 and dec-aqxk9y.
