+++
id = "asm-xskhcg"
kind = "assumption"
title = "An Apple Events pass after a finished disk pass walks the delta only, not a fresh horizon backfill"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/src/daemon.rs"]
confidence = 0.7
leash = 2
+++

Made without asking in tsk-atsxt9. The brief asked that an Apple Events fallback "start a fresh backfill from the horizon edge as a first crawl would (no stale cursor)". Built instead: a finished disk pass leaves a watermark and no backfill key, which `backfillStart` (and Rust's `backfill_complete_of`) read as a complete backfill, so the fallback plans the delta (or a lead window for an old watermark) only. Reason: the disk pass already staged every live row of the 365-day horizon, so hours of Apple Events re-reading it would add nothing and would turn coverage back to backfill_pending. No stale cursor survives: the disk pass drops all five backfill keys. A whole-horizon Apple Events backfill does happen when the disk pass left rows deferred (the cursor is restarted at its stamp) or had no watermark. Also: with `--no-body` the disk pass reads no `.emlx` (new rows staged title-only and retried later; changed rows with an indexed body held), so no body is wiped. Reverse if Islam wants the fallback to re-walk the horizon: write `backfill_edge_ms` = stamp on every disk `done`.
