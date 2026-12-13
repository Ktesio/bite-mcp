+++
id = "dec-xbmyqn"
kind = "decision"
title = "The disk pass refuses mass removals and never stages a changed row over an indexed body it cannot read"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["mail", "safety"]
+++

Taken after review of tsk-a763qz. Mass-removal guard: when the snapshot has at least `MailDiskCrawl.massRemovalMinRows` (100) rows and the removals would exceed `massRemovalMaxPercent` (50%) of it, or no live row is left at all, the pass stages no removal, writes no snapshot and keeps the watermark, and stops as `suspicious_removal` so the worker falls back for that pass; a broken read is likelier than the person deleting most of their mail. Removals (vanished rows and the old keys of a renamed account) are staged in batches of their own after every record batch. The upsert (store.rs `ingest`, merge_insert on (app, account, id) with `when_matched_update_all`) replaces every column, nulls included, so a changed row whose body was indexed (body tries 0) but cannot be read this pass is not staged; its old snapshot entry is kept so the change is retried next pass (counted in `held`). A new row with no readable body is still staged title-only. A snapshot that would exceed its row limit at write time stops as `too_many_rows` with nothing written.
