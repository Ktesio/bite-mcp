+++
id = "dec-0zw4ws"
kind = "decision"
title = "A removal record is {app, account, id, removed: true} in an ordinary staged batch"
created = "2026-12-12"
links = ["implements:int-20h904"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailCrawler.swift", "crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailOSATests.swift"]
tags = ["mail", "contract"]
+++

Taken without asking while building tsk-a763qz. The disk pass tells the index that a message left Mail (deleted, or moved: a new ROWID in the target mailbox and the old row gone) with a removal record staged in the same `<jobID>-<seq>.jsonl` batches as every other record. The Swift `CrawlRecord` has an optional `removed`, omitted when nil, so nothing changes for the existing mirrors. A removal's JSON holds exactly `app`, `account`, `id` and `removed: true` (the index key plus the flag), built by `CrawlRecord.removal(app:account:id:)`. The Rust ingest deletes the row with that (app, account, id) key instead of upserting it. Removals go in batches of their own after the pass's records. An account renamed in the Accounts database changes the key, so its rows are re-staged under the new name and removed under the old one.
