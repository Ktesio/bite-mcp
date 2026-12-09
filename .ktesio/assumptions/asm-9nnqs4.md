+++
id = "asm-9nnqs4"
kind = "assumption"
title = "The Rust reading of the backfill: complete needs a watermark, an edge at the watermark's horizon is complete, and..."
created = "2026-12-09"
links = ["implements:int-gmrvvh", "depends_on:dec-0s3jhm", "depends_on:asm-703mbm"]
paths = ["crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
tags = ["unattended", "resilience", "mail", "status"]
confidence = 0.75
leash = 3
+++

...backfill_pending ranks after a crawl's own cause

Calls made building tsk-eh1yrw (dec-0s3jhm, asm-703mbm) without asking. (1) `Seen.backfill_complete` is false whenever there is no `mail_completed_at` (a first crawl, a wipe, a rebuilt store), even if the file says `backfill_complete: true`, as the worker's `backfillStart` resets the cursor then. With a watermark it is true when the flag is true, when there is no `backfill_edge_ms` key at all (an older worker), or when the edge is at or below the watermark less 365 days ("nothing to backfill": the plan has no window left); a key present but not a whole number (null) is pending. (2) `coverage.mail.reason` keeps a crawl's own cause first: alive (`crawling`/`waiting_mail`), `blocked`, a dead `waiting_mail`, `crawl_failed`, then `never_crawled`, then `backfill_pending` (fresh watermark, backfill pending), then `stale` (a stale watermark wins over a pending backfill). (3) The `backfill_pending` hint sits after the backoff and the generic blocked hint, before the staged batches. (4) The daemon gate: a pending backfill skips only the watermark gate; spacing, own start, backoff and a block hold it as before. In practice the spacing (from `updated_at`, never older than the watermark) already dominates the watermark, so the change mostly shows in `indexer.next.held_by`; the table rows set the stamps apart to tell the gates apart.
