+++
id = "asm-e6njmz"
kind = "assumption"
title = "Only live rows with date_sent > 0 inside the horizon are read; rows of unnamed accounts are skipped"
created = "2026-12-12"
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["mail"]
confidence = 0.7
leash = 2
+++

Taken without asking while building tsk-a763qz. The sweep reads `deleted = 0 AND date_sent > 0 AND date_sent >= horizon`: a NULL or 0 date sent is outside the horizon, as the Apple Events crawl's date windows leave it. A live row whose mailbox's account the Accounts database does not name (an orphan, a local store) is counted in `unresolved`, never staged, and removed from the index if an earlier pass had staged it; when no mailbox's account resolves at all the pass stops as `account_names_unavailable`. Container is the mailbox url's last decoded path component, so a nested `Projects/INBOX` is `INBOX` like a top-level one.
