+++
id = "dec-0s3jhm"
kind = "decision"
title = "Mail backfill resumes from a cursor in the crawl state, and a pending backfill starts crawls on its own"
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-d5nwnj", "depends_on:dec-xz5t2q"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "resilience", "mail", "schema"]
subject = "backfill cursor"
+++

Taken without asking on 2026-12-09, while nobody could answer. Today a crawl that stops in window 20 of 35 restarts from the lead window and a watermark under seven days old turns the next one into a delta, so the 365-day horizon is never reached without `bite index rebuild --full`. The worker writes `backfill_edge_ms` into `crawl-state.json` after each completed backfill window (the oldest edge covered so far; absent until a full plan has begun), stamps `mail_completed_at` after the lead window (the index is caught up to now from there; the watermark is what the delta gate and the Mail coverage read), and a crawl's plan is the delta since the watermark plus the backfill windows from the edge down to the horizon: it resumes where it stopped and, once the edge reaches the horizon (`backfill_complete: true` written), plans only the delta. The daemon's gate lets a crawl start while the backfill is pending without waiting for the watermark (one crawl after another, spaced like any other: the spacing gate stays). `coverage.mail` gains `backfill_edge_ms` and `synced` requires the edge at the horizon (within one backfill window of it) as well as a fresh watermark, so `coverage.complete` means 365 days. A skipped mailbox in a window leaves that window's edge uncrossed (it is retried by the next crawl). `bite index rebuild --full` still resets the edge. Over a progress file of its own: one writer and one file, the crawl state.
