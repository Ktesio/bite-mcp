+++
id = "dec-nnrtcj"
kind = "decision"
title = "The worker's Mail pass is the disk pass when the probe is ready, else Apple Events; the state says mail_source"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlMain/main.swift", "crates/bite-mcp/src/daemon.rs", "crates/bite-mcp/src/index.rs", "docs/protocol.md"]
+++

Taken without asking while building tsk-atsxt9 (int-20h904#ac1, #ac5), on dec-bjyev8, dec-8h1r5d and dec-0zw4ws. `MailCrawler.runMailPass(jobID, mailboxFilter, forceFull, probe, snapshot, nowMs, disk, appleEvents, progress)` decides the Mail part of a crawl pass; `runCrawlWorker` calls it with `MailDiskLog.shared.current()`, `MailDiskCrawl.snapshotURL()`, a disk runner over the production staging sink (same staging dir, job id and SeqCounter the mirrors continue) and `runJob` as the Apple Events runner.

Only a pass over all of Mail may read the disk: a bulk job (`bulk-*`) or a `--mailbox` crawl runs Apple Events and copies `mail_source`/`mail_source_reason` from the file untouched, like the cursor. Probe `ready`: the disk pass runs (probe reused, no Apple Event, no awaitMailAccess). Its snapshot file is deleted first on `--full` and when the state has no usable `mail_completed_at` (first crawl, wipe, rebuilt store, future stamp), so the pass re-stages every live row of the horizon; otherwise it resumes from the snapshot, whatever passes ran in between. The watermark stays only in the snapshot (no state key).

Terminal writes of a disk pass: finished and complete -> `done`, `mail_completed_at` = the pass's start (later `done` writes of the job keep it), `mail_source: disk`, and none of `backfill_edge_ms`, `backfill_complete`, `backfill_skip_count`, `backfill_skip_edge_ms`, `backfill_gaps`. Finished with rows deferred by the row budget -> `done`, the same stamp, the cursor restarted at it (`backfill_edge_ms` = stamp, `backfill_complete: false`, no skip keys), so the status reads backfill_pending and the indexer starts the next pass without the watermark gate. `cancelled` -> cancelled, failures kept. `write_failed` -> `failed`, failures +1, window `mail pass: disk (write_failed)`. Any other stop (no_access, not_found, unknown_schema, open_failed, account_names_unavailable, suspicious_removal, query_error, too_many_rows) falls back to Apple Events in the same pass. Every Apple Events pass over all of Mail writes `mail_source: apple_events` and, when the disk was not used for a reason, `mail_source_reason` (a MailDiskCrawlStop token); a disk pass writes no reason. Absent `mail_source` = unknown (an older worker). The worker logs and labels `mail pass: disk` / `mail pass: apple_events (<token>)`, tokens only.
