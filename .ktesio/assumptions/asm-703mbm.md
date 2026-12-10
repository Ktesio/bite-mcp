+++
id = "asm-703mbm"
kind = "assumption"
title = "Backfill edge: a stale watermark plans a lead window back to watermark minus the overlap, a done with a skipped..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-0s3jhm"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "docs/protocol.md"]
tags = ["unattended", "resilience", "mail"]
subject = "backfill edge rules"
confidence = 0.7
leash = 2
+++

...catch-up mailbox stamps the plan's time, and a watermark with no edge reads as complete

Three calls the backfill worker's author made while building dec-0s3jhm, recorded here since the agent could not. (1) A watermark older than the delta's maximum age plans a lead window that reaches back to the watermark less the two-day overlap when that is older than 30 days, and keeps the backfill edge. (2) The watermark is stamped with the plan's time (when the delta or lead window began), not the clock at the end, and a `done` whose catch-up window had a skipped mailbox stamps it too (that mailbox is covered by the next crawl's overlap). (3) A crawl state with a watermark but no `backfill_edge_ms` is an older worker's and reads as complete: the Rust status does not report a pending backfill for it, and the worker writes `backfill_complete: true` on its next crawl. Known limit: a mailbox skipped every time holds the edge at its window for good, so the backfill never completes; a retry cap is later work.
