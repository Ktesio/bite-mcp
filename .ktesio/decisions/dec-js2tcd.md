+++
id = "dec-js2tcd"
kind = "decision"
title = "Mail backfill review fixes: a skipped or empty catch-up withholds the watermark, an unreadable edge restarts the..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-0s3jhm", "depends_on:asm-703mbm"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/BackfillTests.swift", "docs/protocol.md"]
tags = ["unattended", "resilience", "mail"]
+++

...cursor, the 20,000 cap counts as walked

Taken in the slc-vxxn2b review-fix round (Swift worker). (1) A window is complete only when at least one target mailbox was walked and none skipped (`BackfillProgress.windowEnded`): a crawl with no target (no mailbox listed, a `--mailbox` filter matching none) moves neither the watermark nor the edge. (2) A `done` stamps `mail_completed_at` only when its catch-up window (delta or lead) completed, with the plan's time; a skipped mailbox in the catch-up, or no mailbox walked, keeps the file's watermark (none stays none), through the terminal and the post-mirror `done` alike (`CrawlState.setWatermarkFromCatchUpOnly`, set by `startBackfill`). This replaces part (2) of asm-703mbm (a `done` with a skipped catch-up mailbox used to stamp the plan's time). (3) A `backfill_edge_ms` key present but not a non-negative JSON integer (null, string, negative, fractional, boolean) reads in Swift as a cursor restarted at the plan's now, not complete whatever `backfill_complete` says, so it agrees with Rust's `as_u64` reading it as pending (Rust still lets `backfill_complete: true` win over such a key); `backfill_complete` counts only as a JSON `true`. (4) `writeState` reads the keys it keeps and replaces the file under one lock; across processes the indexer runs one worker at a time and bulk or filtered jobs only copy these keys. (5) A mailbox walk that ends at the 20,000-message cap counts as walked: `walkPlan` always covers the mailbox's 20,000 newest positions, so the cap is a fixed bound and holding the edge on it would keep any mailbox over 20,000 messages from completing its backfill; the edge means walked down to it or to each mailbox's 20,000 newest messages, whichever first. Known limit kept: an account whose mailbox listing fails is not a target and does not hold any window.
