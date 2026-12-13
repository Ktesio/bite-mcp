+++
id = "asm-fj7zww"
kind = "assumption"
title = "Disk records leave junk unset; the whole-row upsert nulls a junk flag the AE crawl set"
created = "2026-12-12"
supersedes = ["asm-53ramt"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift"]
tags = ["mail"]
confidence = 0.6
leash = 2
+++

Restates asm-53ramt after review of tsk-a763qz with what the store does. envelope-v1's checked `messages` columns hold no junk; Mail keeps junk levels on `server_messages` (junk_level, junk_level_set_by_user), outside the layout the reader verifies and with values never read on a real Mac, so mapping them now would be a guess. The disk record omits `junk`; bite-index store.rs `ingest` runs merge_insert on (app, account, id) with `when_matched_update_all`, which writes the incoming null over a junk flag the Apple Events crawl had set, and the search filter `junk IS NOT NULL AND junk = v` then matches that row for neither value. Revisit by adding server_messages to the probe and mapping junk_level once its values are seen.
