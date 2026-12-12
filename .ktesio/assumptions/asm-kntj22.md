+++
id = "asm-kntj22"
kind = "assumption"
title = "A live row of an account the Accounts database stops naming is carried over, not removed or re-staged"
created = "2026-12-12"
supersedes = ["asm-e6njmz"]
paths = ["crates/bite-mcp/swift/Sources/BiteCrawlCore/MailDiskCrawl.swift", "crates/bite-mcp/swift/Tests/BiteBridgeTests/MailDiskCrawlTests.swift"]
tags = ["mail"]
confidence = 0.7
leash = 2
+++

Restates asm-e6njmz after review of tsk-a763qz. The sweep reads `deleted = 0 AND date_sent > 0 AND date_sent >= horizon`: a NULL or 0 date sent is outside the horizon, as the Apple Events crawl's date windows leave it. A live row whose mailbox's account the Accounts database does not name (an orphan, a local store, or an account that stopped resolving) is counted in `unresolved`, never staged, and carried into the new snapshot unchanged when an earlier pass knew it, so it is never removed for that reason. When no mailbox's account resolves at all the pass stops as `account_names_unavailable`. Unresolvable mailboxes are remembered for the pass, so the Accounts database is read once per pass. Container is the mailbox url's last decoded path component, so a nested `Projects/INBOX` is `INBOX` like a top-level one.
